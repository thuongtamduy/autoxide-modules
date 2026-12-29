# Quyết định

Chỉ điều đang áp dụng, theo chủ đề; đổi thì sửa tại chỗ (git giữ lịch sử). Mục ghi "(chủ dự án, …)" agent không tự
đổi — muốn đổi thì hỏi.

## Giấy phép

- PolyForm Shield 1.0.0 (chủ dự án, 24/12/2026): ai cũng dùng và sửa được, kể cả để kinh doanh; không được dùng để làm sản phẩm cạnh tranh; bản chép phải kèm
  `LICENSE.md` và dòng "Required Notice" ở `NOTICE`. Core Autoxide vẫn là `MIT OR Apache-2.0`. SPDX không có mã cho giấy phép này nên `Cargo.toml` ghi `LicenseRef-…`.
  Luật `license` của core không áp cho module ở repo ngoài.

## Phạm vi và core

- Core Autoxide đã đủ làm nền. Module nghiệp vụ làm ở repo này, không sửa core. (chủ dự án, 21/12/2026)
- Màn quản trị core đã có (tổ chức, người dùng & quyền, đăng nhập, hộp việc / thông báo, media / file, API key,
  webhook, nền tảng, dữ liệu cá nhân) không làm module mới — giao diện gọi thẳng API core. (chủ dự án, 21/12/2026)
- Khả năng dùng chung đủ cả ba điều kiện (không chứa khái niệm của một ngành; từ hai module trở lên sẽ cần hoặc rõ ràng
  chung; hợp hướng core — cắm module dễ, chạy SQLite + Postgres) thì không viết trong module: ghi
  `docs/CORE-REQUESTS.md`, báo phiên điều phối, làm tiếp phần khác. Thiếu một điều thì viết trong module.
  (chủ dự án, 21/12/2026)

## Chia module

- Chia theo phân hệ nghiệp vụ, không theo giao diện. Web / mobile web và trang quản trị là giao diện (repo riêng) gọi
  chung một API; mỗi module phục vụ cả endpoint quản trị lẫn endpoint công khai. (chủ dự án, 21/12/2026)
- Phải ghi chung một transaction thì cùng module; chỉ tham chiếu bằng ID thì tách module. (chủ dự án, 21/12/2026)

## Sáu thứ phủ đủ

Mọi module phải phủ sáu thứ dưới, hay ghi lý do "không cần" ở mục của module trong `MODULES.md`. Thiếu mà không có lý do thì module chưa xong. (chủ dự án, 24/12/2026)

| Thứ | Module phải có | Áp dụng |
| --- | --- | --- |
| MCP | Việc làm được qua REST có tool cùng permission, cùng service | đang áp dụng |
| AI | Mọi trường người dùng nhập được khai cách đọc với core (`unstable::content`, ở `modules/<module>/src/moderation.rs`; cách khai ở mục Module `moderation`) | đang áp dụng |
| Thông báo | Việc quan trọng tự xảy ra hay cần người xử lý thì báo đúng người có quyền, qua module `notifications` của core; "nếu có", không bắt cài | ngay với module mới; làm bù cho module đã xong |
| Nhập / xuất file | Dữ liệu chính nhập được bằng file (chạy thử, lỗi theo dòng) và xuất ra được, đúng quyền | ngay với module mới; làm bù cho module đã xong |
| Tìm kiếm chung | Khai thứ tìm được: tên, địa chỉ mở, quyền xem | từ khi có cách khai chung |
| Số liệu tổng quan | Khai vài con số chính, đúng quyền và chi nhánh | từ khi có cách khai chung |

Đây là luật chung của core (`docs/DECISIONS.md` của core, "Sáu thứ mỗi module phủ đủ"); bảng này là cách áp dụng ở repo này. Riêng AI: làm module là phải phủ; cửa hàng không bật
thì phần AI nằm yên và module vẫn chạy đủ; bật và gắn khoá là dùng được ngay, cả với dữ liệu đã có, không phải viết thêm code. Có test cho cả hai trạng thái. (chủ dự án, 24/12/2026)

Module đã xong thì làm bù: thông báo trước, rồi nhập / xuất. Bảng có / không cần / chờ core của từng module ở `MODULES.md`. Tìm kiếm chung (`FinderSource`), số liệu tổng quan
(`FigureSource`) và khung xuất (`Manifest::exporters`) có chỗ cắm ổn định của core; mọi module đã dùng thứ mình cần, chỗ nào không thì lý do ở mục của module.

**Xuất file qua khung của core** (`POST /api/v1/kernel/exports`, tool `kernel.create_export`; 26/12/2026): `catalog.products`, `catalog.categories`, `catalog.brands`, `content.entries`, `content.terms`, `moderation.keywords`.

- Bộ lọc khai bằng `ExportFilter`, nên REST và tool MCP nhận cùng tham số, core kiểm giá trị. Trong module, bộ lọc là điều kiện THÊM bên cạnh `principal.scope(…)`: đơn vị ngoài phạm vi hay ID lạ ra file không dòng nào, không phải lỗi. Mỗi
  bộ lọc có test riêng, vì core chỉ thấy bộ lọc không được đọc, không thấy bộ lọc đọc rồi mà không áp. `moderation.keywords` không có bộ lọc: tối đa 500 dòng.
- File nằm ở kho file 7 ngày, tối đa `AUTOXIDE_EXPORT_MAX_ROWS` dòng, chỉ người tạo tải được và phải còn đủ quyền như lúc tạo. Mỗi người ba lượt đang chờ hay đang chạy. Không có kho file (module `files` tắt) thì 503.
- **Chặn công thức** là việc của core (từ 0.8.0 cả đoạn sau `;`, tab, xuống dòng trong một ô); module không tự thêm. `modules_common::csv` (đọc CSV gửi trong request) thêm và gỡ dấu theo đúng luật đó, vì nó đọc cả file
  xuất bằng khung của core.
- Đã gỡ hẳn cách cũ, không giữ hai đường: `/catalog/exports…`, `GET /content/entries/export`, `GET /content/terms/export`, bốn tool `catalog.create_export`, `catalog.get_export`, `content.export_entries`, `content.export_terms`, event
  `catalog.export_requested`. Giao diện phải đổi sang endpoint của core.

**Khai tìm kiếm và số liệu** (AI quyết, 24/12/2026):

- Lọc bằng `CallerScope::filter`, cùng quyền đọc với danh sách của module: ai không thấy dòng nào ở danh sách thì cũng không tìm ra, không đếm được nó. Có test so hai bên.
- Thứ tìm được có một cột khoá tìm (`search_text`, `search_key` hay `search_folded`) (`word_key` của core) ghi cùng câu với tên, và chỉ mục chữ (`create_text_index`): gõ không dấu, đầu từ, khác thứ tự đều ra, như nhau trên hai database.
- Mỗi số một câu đếm trên index: core cho mọi nguồn của một lần hỏi chung 300 ms.
- `screen` là khoá màn của trang quản trị. Module không khai menu điều hướng (giao diện là repo riêng), nên giao diện phải có các màn: `menus.menus`; `engage.forms`, `engage.form_submissions`, `engage.comments`,
  `engage.newsletter_lists`, `engage.newsletter_campaigns`, `engage.newsletter_subscribers`; `moderation.items`; `customers.customers`, `customers.members`; `inventory.warehouses`, `inventory.stock`, `inventory.lots`, `inventory.suppliers`, `inventory.purchases`, `inventory.transfers`, `inventory.serials`; `orders.orders`; `promotions.programs`; `shipping.parcels`.

**Thông báo dựng sẵn của core (từ 0.7.0) không trùng với module** (đối chiếu 25/12/2026): lượt nhập / xuất qua khung của core đã có `notifications.import_finished`, `notifications.export_finished` (và `_failed`) gửi người bấm, nên `catalog` và
`moderation` không tự báo hai việc đó. `engage.campaigns_stopped` giữ dù máy chủ thư hỏng thì core cũng báo (`notifications.mail_server_failing`): tin của core cho người giữ cấu hình, để sửa máy chủ; tin của `engage` cho người gửi bản tin, để gửi tiếp hay huỷ đợt.

**Lệnh qua MCP trong nhật ký:** event ghi bằng `Actor::from`, nên lệnh một người gửi qua MCP giữ loại người dùng và mang dấu `details.access.via: "mcp"`. Sổ riêng của module (`restricted_by_kind`, `creator_kind`, sổ bình luận) vẫn ghi `agent` (`modules_common::caller::kind`).
Hai bên khác nhau có chủ đích: nhật ký tách danh tính với kênh gọi, sổ của module chỉ có một cột.

**REST và tool MCP đi cùng nhau:** luật `mcp-parity` của `cargo autoxide check` (từ core 0.8.0) đòi mỗi endpoint quản trị có tool cùng việc, cùng quyền, nhận `version` khi endpoint nhận `If-Match`. Tên khác nhau thì khai ở `mcp-parity-pairs.txt`
của module; cố ý không có tool thì ghi lý do ở `mcp-parity-allow.txt`, và chỗ CHƯA có tool cũng ghi ở đó, có rồi thì xoá dòng. `server/tests/mcp.rs` kiểm thêm: endpoint chờ người duyệt lệnh của agent thì tool cũng chờ. Lệnh xoá không lấy lại được của `catalog` (danh mục, thương hiệu, thuộc tính, bộ sưu tập, bảng giá, bản nháp giấy tờ,
biến thể, sản phẩm trong thùng rác, thu hồi file bán, xoá tên người và chứng cứ) thì agent chờ người duyệt, ở cả REST lẫn tool (26/12/2026); gỡ giá, gỡ bảo hành, bỏ vào thùng rác thì không, vì đặt lại được.

**Nhập file có hai cách, chọn theo cỡ:** `catalog` dùng khung nhập của core (`autoxide_kernel::imports`: chạy nền, tới 100.000 dòng); `moderation`, `content`, `engage`, `customers` nhận CSV ngay trong request (`modules_common::csv`): vài nghìn dòng, trả kết quả và lỗi `lines.<dòng>.<cột>` ngay.
Khung của core đã ổn định; các module đó chuyển sang khi có file quá trần hiện nay. (điều phối quyết, 24/12/2026)

## Bộ quét nội dung

- **Bộ quét nội dung** (chủ dự án, 24/12/2026): một module riêng quét chữ, ảnh người dùng nhập và CẢNH BÁO; mọi module, kể cả module sau, khai được
  trường của mình.
  - Chỉ cảnh báo, không tự khoá hay ẩn: máy có lúc nhầm. Người quản trị xếp lại nhóm (khi đó luật tự ngừng bán, ẩn trang) hay đánh dấu "không sao" để
    khỏi báo lại.
  - Chạy nền sau khi lưu. Bộ quét tắt, lỗi hay hết tiền thì việc nhập và bán vẫn chạy như thường.
  - Không quét "mọi ô": trường không khai thì không quét. Mật khẩu, mã OTP, khoá bí mật, thẻ, giấy tờ tuỳ thân không bao giờ khai được. Hồ sơ khách, địa
    chỉ, đơn hàng không gửi cho AI bên ngoài.
  - Lời gọi AI nằm ở module này. Core vẫn không gọi nhà cung cấp AI.
  - **Phủ đủ như MCP** (chủ dự án, 24/12/2026): module làm tới đâu thì MCP và AI phủ tới đó; thiếu một trong hai là module chưa xong. Mỗi trường người dùng
    nhập được phải khai một trong ba: AI quét, chỉ quét từ khoá, hay không quét kèm lý do (dữ liệu cá nhân, secret, không phải chữ hay ảnh). "Phủ đủ" là
    trường nào cũng đã được xét, không phải trường nào cũng gửi cho AI. Có kiểm tự động: trường mới chưa khai thì CI đỏ.
  - Mỗi cửa hàng tự gắn khoá AI của mình và trả tiền thẳng cho nhà cung cấp; hệ thống không trả hộ, không tính lại tiền AI. (chủ dự án, 24/12/2026)

## Cách làm

- Phát triển nhanh: ghim core một mốc cố định, không đụng core; CI chỉ build + test module của repo, giữ cache build;
  trên máy mỗi phiên chỉ chạy test phần vừa sửa trên cả SQLite và Postgres; việc nhỏ 1–3 mục mỗi phiên, 3–5 phiên song
  song khi không chung file. (chủ dự án, 21/12/2026)
- Core nâng cấp thì module phải nâng theo được: chỉ dùng API ổn định của core (`xtask/stable-surface.txt`,
  `docs/COMPATIBILITY.md` của core); ghim core một chỗ (các dòng `autoxide*` trong `[workspace.dependencies]`, cùng một tag); mỗi bản
  core mới là một việc riêng theo `docs/UPGRADING-CORE.md`; có kiểm migration lùi / nâng từ bản trước.
  (chủ dự án, 21/12/2026)
- Đường lùi (`down`) của mọi migration `content` có test trên dữ liệu thật ở mọi bảng, từng bước lùi – nâng – lùi, trên cả hai database
  (`migration_tests.rs`): schema phải đúng y bước trước, dòng và giá trị còn nguyên trừ thứ migration cố ý đổi. Bảng mới mà chưa có dữ liệu
  mẫu ở `fill` thì test đỏ. Lùi m0003 đưa mọi mục về nháp: bản trước không có bản đã đăng, để `published` thì nâng lại quản trị thấy
  "đang đăng" mà website 404 (chỉ sửa `down`, `up` và schema không đổi).
- Mã chạy thật của module không dùng `autoxide_kernel::unstable::…`, trừ BA chỗ. Chỗ thứ hai: `unstable::tenancy::RelocationCheck` ở `catalog/src/relocation/{copying,merging,splitting}.rs` và `content/src/relocation_check.rs`, vì không có phần ổn định nào cho module thấy dòng bị bỏ hay bỏ lại một dòng lúc gộp khách, hay hỏi cây của khách cũ trong transaction chép lúc tách, mà thiếu nó thì một nhánh có thể mất điều kiện bán hay lệnh ẩn theo luật, hồ sơ tác giả đã xoá theo yêu cầu trở lại, và chuyên mục của khách nhận bị khách kia đổi (28/12/2026).
  Chỗ thứ ba: `unstable::tenancy::{TablePolicy, OnMerge}` ở `moderation/src/lib.rs`, để khai "chép khi tách, giữ bản của khách nhận khi gộp" cho từ khoá và nhóm từ đã tắt; phần ổn định chỉ có `copy_on_split`, gộp thì cộng hai bên (`CORE-REQUESTS.md`; do AI chọn 28/12/2026).
  Chỗ thứ nhất: `unstable::content` (khai trường nội dung, `ContentSource`, `Contents`, `ContentChecker`), vì hợp đồng đó
  của core chưa có bản ổn định và module nào cũng phải khai (`CORE-REQUESTS.md` xin đưa lên ổn định). Vì vậy cả mười module bật feature `unstable` của kernel ở `[dependencies]`, và trình biên dịch không còn chặn thứ
  thử nghiệm khác: người xem lại phải giữ. Nâng core thì đọc kỹ phần này trước.
  Ngoài ra chỉ TEST dùng vài thứ thử nghiệm của core, vì chưa có bản ổn định: `unstable::storage::Storage` (kho file trong bộ nhớ), `unstable::config::ConfigSource` (đọc cấu hình giả),
  `unstable::access::StepUp` (người phải xác nhận lại đăng nhập), `unstable::access::PermissionHolders` (gửi thật qua `notifications`), `unstable::migration::Migrator` (lùi /
  nâng tay), `unstable::db::SqlQueries` (bảng không có record) và feature `unstable` của `autoxide-testkit` (xuất / xoá dữ liệu của một người). Chúng nằm trong
  khối `#[cfg(test)] mod … {}` (`content/src/support_tests.rs`…), dạng duy nhất luật `unstable-feature` của core nhận là mã test. Bỏ dấu tiếng Việt cho slug và tìm kiếm tự viết
  (`modules-common/src/text.rs`, bảng chữ có dấu) thay vì `search::fold` của kernel: vài chục dòng, không
  phải thêm thư viện.
- Database: chỉ hỗ trợ và chỉ test trên SQLite và PostgreSQL 19 (chủ dự án, 25/12/2026). CI dùng `postgres:19-alpine`. Không dùng thứ chỉ PostgreSQL có.
- Ghim core theo tag phát hành (hiện `v0.9.1`); mọi dòng `autoxide…` trong `Cargo.toml` cùng mốc (`autoxide-auth`, `-privacy`, `-mail` chỉ cho test của `server`); CI cài `cargo-autoxide` theo mốc đọc từ `Cargo.toml` (`scripts/core-ref.sh`).
- **Không giữ nhau bằng `Arc` thành vòng:** module góp một `SettingGuard` thì guard đó sống trong dịch vụ cài đặt của core, mà module nào cũng giữ dịch vụ đó; guard giữ ngược lại module bằng `Arc` là không gì được giải phóng, kèm mọi kết nối database. Guard, và phần đưa cho module khác giữ, dùng `Weak`.
  `server/tests/released.rs` dựng mọi module rồi bỏ app và đòi mọi phần công bố phải chết theo. Chương trình thật không thấy lỗi này (nó sống tới lúc tắt), nhưng mỗi app trong test để lại khoảng 50 MB: 20 bài của `shipping` chạy một luồng từng lên 1,6 GB và còn tăng, nay đứng ở 0,6 GB.
- Thread chạy test có stack 8 MiB (`RUST_MIN_STACK` trong `.cargo/config.toml`, như core): bản debug của một request qua
  khoảng 20 lớp middleware dùng quá 2 MiB mặc định nên test dài tràn stack. Chương trình chạy thật không cần: core tự đặt
  cỡ stack cho runtime của nó.
- **Nhánh** (chủ dự án, 22/12/2026): không có `develop`. Mỗi module mới (hay đợt việc lớn của một module) một nhánh
  `claude/<module>` tách từ `main`; nhiều phiên cùng làm chỉ push vào nhánh đó (mỗi phiên gộp nhánh module mới nhất
  trước khi push). Xong hết module thì một phiên tích hợp chạy đủ `./check.sh` trên SQLite và Postgres,
  `scripts/upgrade-check.sh` từ `main`, kiểm độc lập cả module, rồi merge vào `main` **một lần**. Hotfix: nhánh riêng
  `claude/hotfix-<tên>` từ `main`, xong merge vào `main`. Không mở PR. Vì: CI chỉ chạy khi push `main` hay mở PR, mỗi
  lần chạy trọn bộ test trên hai database; push nhánh không chạy CI nên giữa chừng mỗi phiên tự chạy test phần mình
  trên cả hai database.
- Tên chương trình tạm `axm` cho tới khi chủ dự án đặt; đặt ở một chỗ (`server/Cargo.toml`, `[[bin]] name`).
- Cấu hình của module dùng tiền tố `APP_<MODULE>_` (vd `APP_CONTENT_LOCALES`): không trùng `AUTOXIDE_` của core, và
  không phụ thuộc tên chương trình nên đổi tên không phải đổi cấu hình.
- Crate module đặt tên đúng tên module (`content`, `menus`…), không tiền tố: không phát hành lên
  crates.io.
- **CI chia shard song song và ở nhánh chỉ test crate bị đụng** (chủ dự án duyệt, 28/12/2026; `.github/workflows/ci.yml`).
  Trước đó một lượt mất 61–80 phút, lần đầu sau khi nâng core 99 phút, nên sửa một dòng cũng phải chờ chừng ấy.
  - Ba loại job: `plan` chọn crate và shard (`scripts/ci-plan.py`); `lint` (định dạng, luật core, clippy, build) luôn kiểm
    cả repo; `test (<shard>)` mỗi shard một database, tám shard khi chạy đủ. Job `ci-ok` là tên cố định để đặt làm check
    bắt buộc. Một shard đỏ thì các shard khác bị huỷ (`fail-fast`). Lệnh vẫn chỉ ghi ở `check.sh`: CI chọn bằng
    `CHECK_STEPS`, `CHECK_PACKAGES`, `CHECK_TEST_RUNNER`, `CHECK_PARTITION`; trên máy không đặt gì thì chạy trọn bộ như cũ.
  - **Khi nào chạy đủ:** push `main`, PR, chạy tay trên `main`, và chạy tay với `full=true`
    (`gh api -X POST repos/<chủ>/<repo>/actions/workflows/ci.yml/dispatches -f ref=<nhánh> -f 'inputs[full]=true'`).
    Chạy tay không kèm gì ở nhánh khác thì theo phạm vi đụng.
  - **Phạm vi đụng:** xét file đổi từ lần CI xanh gần nhất của nhánh (mỗi lần xanh đã kiểm hết thứ đổi từ lần xanh
    trước nó); chưa xanh lần nào, hay không đổi gì từ đó, thì từ chỗ nhánh tách khỏi `main`. Crate có file đổi, mọi
    crate dùng nó (trực tiếp hay gián tiếp), và crate dùng một trong số đó chỉ ở `[dev-dependencies]` thì được test; vì
    vậy `server` luôn được test. Đổi `modules-money/`, `modules-common/`, `server/` hay bất cứ thứ gì ngoài
    `modules/<tên>/` và tài liệu (`Cargo.toml`, `Cargo.lock`, workflow, script, `check.sh`, `.cargo/`…) thì chạy hết.
  - **Shard** ghi ở bảng `SHARDS` của `scripts/ci-plan.py`: PostgreSQL có `shipping` chia ba lát, `promotions` +
    `inventory`, `orders`; SQLite có `shipping` + `orders`; mọi crate còn lại vào `sqlite-rest` / `postgres-rest`. Module mới tự vào `-rest`. Script dừng nếu có crate bị bỏ sót hay chạy hai lần. Shard nào lâu
    quá thì tách crate khỏi `-rest` hay thêm lát.
  - **Test bằng `cargo nextest`** (bản ghim, kiểm mã băm, chỉ CI cài): mỗi test một tiến trình, nhiều file test chạy
    cùng lúc, và chia được một crate cho nhiều máy. Nó không chạy doc test nên `check.sh` gọi thêm `cargo test --doc` ở
    shard có `server`. Trên máy vẫn là `cargo test`.
  - Database PostgreSQL của CI tắt `fsync`, `synchronous_commit`, `full_page_writes` và đặt `max_connections = 300`.
    Giữ 4 test cùng lúc: đo trên máy 4 nhân, 4 đã dùng 95–99 trên 100 kết nối và có test đỏ vì hết kết nối; 8 không
    nhanh hơn. Chạy tay trên máy gặp "too many clients" / "Connection pool timed out" thì nâng `max_connections`.
  - Commit chỉ đổi `docs/**` hay `*.md` ở gốc repo thì bỏ dựng và test (`*.md` trong `modules/` vẫn chạy).
  - Cache: `full` (job `lint`) và `test` (mọi shard dùng chung, chỉ `sqlite-rest` ghi); chỉ `main` ghi. Lần đầu sau
    khi nâng core không có cache nên mọi job tự dựng core.
  - Một lượt đủ có 9 job chạy cùng lúc (`lint` và tám shard). GitHub gói miễn phí cho khoảng 20 job cùng lúc (theo tài
    liệu GitHub, chưa kiểm trên tài khoản này), nên lượt đủ thứ ba chạy song song sẽ phải xếp hàng.
  - **CI dựng thư viện với `opt-level = 1`**; máy của phiên chỉ khi có gói dựng sẵn (dưới), không thì giữ 0. Đo trên máy 4 nhân, 38 test của `catalog`: SQLite 39 → 19 giây, Postgres
    75 → 39 giây; đổi lại lần dựng đầu khoảng 18 → 27 phút và mỗi lần sửa dựng lại 19 → 24 giây. Chỉ tối ưu thư viện ngoài core: 23 và 46 giây. Chỉ tối ưu
    khoảng mười thư viện JSON hay dùng: không nhanh hơn (37 và 76 giây).
  - **`-p <module>` và `--workspace` dùng chung thư viện đã dựng** (24/12/2026): bốn dòng `same-…` ở `modules-common/Cargo.toml` bật sẵn tính năng
    mà `server` bật ở `hashbrown`, `rand`, `reqwest`, `tracing-subscriber`; module nào dùng module khác có `testing` của core
    `notifications` thì bật `testing` ở `[dev-dependencies]` của mình. Trước đó đổi giữa hai kiểu lệnh là dựng lại khoảng 40
    crate, cả core (đo: 22 phút, máy 4 nhân, thư viện `opt-level = 1`).
  - **`scripts/same-features.py` chạy trong bước `lint` của `check.sh`** (25/12/2026): so từng bản dựng (tính năng và mọi thứ
    bên dưới) của `test`, `check --all-targets`, `check --lib` (luật `compile-alone` của `cargo autoxide check`). So theo
    tên thư viện thì sót: bản `hashbrown` cho macro trông y hệt bản còn thiếu cho code chạy.
    Đo trên máy 4 nhân, target lạnh có gói, hai lần mỗi lệnh, trước → sau: `check -p menus --all-targets` 335–340 →
    96–99 giây; dựng test `-p menus` 768 → 241 giây; `cargo autoxide check` lần đầu 353–362 → 122–123 giây. Thư viện ngoài
    repo bị dựng lại: 31–32 → 0. Gói dựng sẵn thêm bộ `check --lib` lớn hơn khoảng 6% (716 → 761 MB).
  - **Phiên mới tải thư viện dựng sẵn** (chủ dự án duyệt, 24/12/2026): `.github/workflows/core-libs.yml` dựng core và thư viện ngoài khi chúng đổi, cất một
    gói (~700 MB) ở release `core-libs` của repo này (chỗ chứa, không phải bản phát hành); hook SessionStart gọi `scripts/core-libs.sh fetch`.
    Nhánh `claude/core-*` và workflow chạy tay với một mốc core dựng gói trước khi mốc lên `main` (25/12/2026); `fetch` lấy gói đúng tên, không
    có thì gói mới nhất.
    Không có gói hay tải hỏng thì cargo dựng như thường. Khi có gói, `~/.cargo/config.toml` của phiên cũng bật `opt-level = 1` cho thư viện, vì gói dựng
    như vậy. Đo trên máy 4 nhân: `cargo check -p menus --all-targets` lần đầu 12 → 3 phút. Không đặt trong setup script của môi trường: nó chỉ
    được lưu khi xong trong khoảng 5 phút.
  - **Số đo** (28/12/2026, runner 4 nhân; máy này với máy kia lệch nhau rõ: cùng một shard có lượt chạy test 11 phút,
    có lượt 23 phút). Thời gian chờ cả lượt:

    | | Trước (ba job) | Sau |
    |---|---|---|
    | Chạy đủ, cache của `main` còn nguyên | 61–80 phút | 25,6 phút (run 52342222882) |
    | Chạy đủ, lần đầu sau khi nâng core (cache của core cũ) | 98,9 phút (run 52323272545) | 43,2 phút (run 52325568844, trước khi cân lại shard) |
    | Nhánh chỉ đụng `menus` | như chạy đủ | 12 phút (run 52347140656) |
    | Nhánh chỉ đụng `orders` | như chạy đủ | 31,2 phút (run 52349351346) |

    Khi có cache, một shard mất 3,5–8 phút dựng và 10–23 phút chạy test; `lint` mất 8–12 phút (luật của core 5–6 phút)
    nên lượt đụng ít crate không xuống dưới mức đó. Số test chạy đủ không đổi: mỗi database 2822 đạt và 1 bỏ qua, như
    `cargo test` trên cùng mã (run 52323272545).
- **Nhịp làm** (chủ dự án, 23/12/2026): gom nhiều việc rồi mới phát hành core một lần (phát hành thưa hơn). Kiểm độc
  lập chỉ cho phần chạm quyền, tiền / thuế / chứng từ, dữ liệu cá nhân, cách ly khách, migration xoá dữ liệu (thay
  danh sách ở mục Gate của `CLAUDE.md`). Các việc không chung file chạy song song.
  - Phiên điều phối giữ thêm trong danh sách (23/12/2026, không phải lời chủ dự án): lọc HTML và link của nội dung người dùng đưa
    vào, cùng thay đổi bảo mật khác, vì lỗi ở đó cho người lạ chạy mã trên website. `CLAUDE.md` ghi danh sách đủ.

## Vận hành

- **Đêm đầu sau khi lên core 0.9.0, dữ liệu của người đã mất tài khoản bị dọn ở MỌI module** (27/12/2026). Job `privacy.forget_gone` (02:00 giờ Việt Nam) hỏi từng module đang giữ dấu của ai (`PersonalData::people`), rồi cho mọi module xoá phần của người không còn tài khoản ở khách nào. Trước đó job chỉ nhìn sổ của
  `privacy`. Dọn rồi không lấy lại được: hồ sơ khách gắn với tài khoản đó, cả điểm và hạng; email, số điện thoại, ghi chú trên đơn đã đóng của họ; giỏ hàng; bài gửi form lúc đăng nhập; đăng ký bản tin; bình luận; hồ sơ tác giả kèm ảnh; và tên họ ở chỗ người lập đơn, lập phiếu kho, viết ghi chú, sửa điểm, đặt hạng, soạn quy tắc điểm. Lịch đăng, gỡ bài đang chờ mà họ
  đặt thì hỏng và người đăng bài được báo, đợt bản tin họ hẹn thì không gửi: đúng như lúc xoá một tài khoản ở chính khách này.
  - **Trước đêm đó, người vận hành phải chắc bảng tài khoản đủ.** Database chính từng khôi phục từ bản sao lưu cũ, hay từng chuyển tài khoản giữa hai hệ thống, thì phải có lại đủ tài khoản TRƯỚC khi job chạy; chưa chắc thì tắt module `privacy` tới khi xong.
  - Khôi phục database về sau cũng vậy: có lại tài khoản trước, rồi mới bật worker.
  - **Khách đã TÁCH ra dựa vào tài khoản ở khách cũ.** Tách nhánh chỉ mang theo tài khoản có vai trò trong nhánh; tài khoản của người mua ở lại khách cũ, còn hồ sơ và đơn của họ sang khách mới và vẫn mang ID đó. Từ bản này, người mua xoá tài khoản ở khách cũ thì trong một ngày khách mới cũng bỏ hồ sơ và liên hệ trên đơn đã
    đóng của họ (tên, địa chỉ trên đơn còn, như mọi lần xoá). Đó là hợp đồng của core: người đã xoá tài khoản thì không khách nào còn giữ dữ liệu gắn với tài khoản đó.
    **Nên ĐỪNG xoá hẳn khách cũ khi khách tách ra từ nó còn bán hàng:** mọi người mua chưa có tài khoản ở khách mới bị coi là đã mất tài khoản, và khách mới mất hồ sơ, liên hệ của họ ngay đêm đó. Muốn dừng khách cũ thì cho tạm nghỉ, đừng xoá (đã ghi `docs/CORE-REQUESTS.md`).
- **Địa chỉ nhận tin của hãng vận chuyển đổi ở bản này** (27/12/2026): cửa hàng đã dán địa chỉ ở trang của hãng thì lấy lại ở `GET /shipping/carriers` và dán lại (vì sao: Module `shipping`, "Hãng vận chuyển"). Tin hãng gửi trong lúc chưa dán lại bị từ chối, và hãng nào không gửi lại đủ lâu thì tin đó mất: dán ngay sau khi lên bản này, rồi so các kiện đang đi và tiền thu hộ của khoảng đó với trang của hãng.
- **Module chỉ nêu ID chắc chắn là tài khoản:** cột do chính module ghi từ người đang gọi. Không nêu ID người ta gõ vào (tài khoản gắn với hồ sơ tác giả), hồ sơ khách không có tài khoản, thư đăng ký nhận tin của người vãng lai, người ký lệnh hạn chế theo luật (giữ làm bằng chứng). Nêu nhầm thì dữ liệu thật bị xoá trong đêm.
  - Đổi lại, người CHỈ có những dấu không được nêu, mà tài khoản nằm ở khách khác, thì không có lượt nào dọn: hồ sơ tác giả gắn với một tài khoản của khách cha ở lại tới khi người quản lý xoá nó (`DELETE /content/authors/{id}`). Người đó xoá tài khoản thì xoá luôn hồ sơ tác giả.
  `menus` và `moderation` không giữ ID người nào.

## Tách / gộp khách

Core tách một nhánh thành khách riêng, hay gộp hai khách (`docs/OPERATIONS.md` của core, mục "Splitting a branch…"). Core chép dòng, chuyển
job đang chờ, ảnh và tìm khách của link trong thư cũ; mỗi module chỉ khai từng bảng, từng loại job đi theo thế nào (`relocation.rs`). Thêm bảng hay
loại job mới mà quên khai thì test `khai_du_moi_bang` đỏ. Test tách và gộp thật ở `relocation_tests.rs` / `tests/relocation.rs` của từng module.

**Cái gì đi, cái gì ở lại khi TÁCH** (khi gộp thì mọi thứ sang; khoá, ID, thời gian luôn giữ nguyên):

| Dữ liệu | Khi tách |
| --- | --- |
| Mọi thứ của website trong nhánh: bài, trang, bản nháp, phiên bản, lịch hẹn, chuyển hướng, vị trí và banner, sổ lệnh ẩn, menu, form và bài gửi, bản tin, bình luận | Đi. Lịch hẹn chạy đúng một lần, ở khách mới, bằng quyền người hẹn đang có ở đó |
| Chuyên mục, thẻ, tác giả ở nút TRÊN nhánh | Thứ bài của nhánh đang gắn (và các chuyên mục trên nó, địa chỉ cũ của chúng) được chép sang, từ đó mỗi bên sửa bản của mình. Còn lại ở lại |
| Sổ hồ sơ tác giả đã xoá theo yêu cầu (chỉ ID) | Chép sang hết: hồ sơ đó không trở lại ở bên nào |
| Lệnh chặn người bình luận, địa chỉ không gửi bản tin ở nút trên | Chép sang hết: tách không gỡ lệnh chặn nào. Bản chép của địa chỉ không gửi chỉ giữ HMAC (nhận ra địa chỉ khi gặp lại, không đọc ra được) |
| Ảnh | Theo bài, tác giả, banner, chuyên mục, menu giữ nó. Hai bên cùng dùng thì mỗi bên một bản. Địa chỉ đã phát ra vẫn mở được; ảnh đang bị đóng vẫn đóng |
| Hàng hoá của nhánh (`catalog`): sản phẩm, biến thể, giá niêm yết, giá đặt riêng, sổ giá, combo, gợi ý, bộ sưu tập, giấy tờ, địa chỉ cũ | Đi. Bảng giá theo giờ và khoá tìm tính lại ở khách mới |
| Kho của nhánh (`inventory`): số tồn, lô, sổ kho kèm giá vốn, số sê-ri, đơn mua, phiếu, hàng đang giữ | Đi theo kho. Nhà cung cấp ở nút TRÊN mà đơn mua của nhánh đang dùng thì chép sang. Lần giữ lấy hàng ở cả hai bên thì mỗi bên giữ phần của kho mình, gộp về thì ghép lại từng phần; phiếu đang đi đường giữa hai bên xem mục Module `inventory` |
| Danh mục, thương hiệu, thuộc tính ở nút TRÊN | Thứ hàng của nhánh đang dùng (danh mục kèm mọi danh mục trên nó) được chép sang, từ đó mỗi bên sửa bản của mình. Còn lại ở lại |
| Nhóm hàng theo luật, quy tắc bán ở nút trên; từ đồng nghĩa | Chép sang hết: tách không nới điều kiện bán nào |
| Sản phẩm, bộ sưu tập, bảng giá, giấy tờ ở nút TRÊN | Ở lại. Combo của nhánh có món ở nút trên thì hết mua được tới khi thay món hay gộp về. Giấy của cơ sở cũ không dùng cho khách mới |
| Khách của nhánh (`customers`): hồ sơ, sổ địa chỉ, ghi chú, nhãn đang mang, dấu vết hồ sơ đã gộp | Đi. Khách ở nút TRÊN ở lại, kể cả người vẫn mua ở nhánh |
| Đơn của nhánh (`orders`): dòng, tiền, lịch sử, trả hàng, cài đặt và cách giao đặt ở nhánh | Đi theo nút bán, cả lần đặt đang dở. Giỏ ở lại. Cài đặt, cách giao ở nút TRÊN ở lại. Tài khoản người mua không có vai trò ở nhánh thì ở lại (core): đơn của họ mở bằng số và mã |
| Khuyến mại của nhánh (`promotions`): chương trình cùng mã, lượt đã dùng, công tắc theo nút, lần sinh mã còn dở, cài đặt | Đi. Lần sinh mã làm nốt ở khách mới. Chương trình ở nút TRÊN ở lại cùng mọi lượt đã đếm; đơn của nhánh từng dùng nó giữ khoản giảm đã chép (mục Module `promotions`) |
| Kiện hàng của nhánh (`shipping`): hành trình, tiền thu hộ, tin của hãng, cách giao, bảng phí, nơi gửi đặt ở nhánh | Đi theo nút bán, cùng đơn của nó. Vùng ở nút TRÊN mà bảng phí của nhánh đang dùng thì chép sang. Cách giao, nơi gửi ở nút trên ở lại. Tài khoản ở hãng (trong bộ nối) ở lại |
| Điểm, hạng của khách (`customers`) | Theo khách. Quy tắc của chương trình chép sang. Điểm của đơn nằm ở bên kia thì giữ lại, gộp về mới khớp (mục Module `customers`) |
| Nhóm, nhãn khách ở nút TRÊN | Thứ khách của nhánh đang mang được chép sang, từ đó mỗi bên sửa bản của mình. Bảng giá của nhóm ở nút trên thì ở lại: nhóm mua giá chung tới khi gắn bảng giá khác |
| Menu, vị trí, trang, bài, chuyển hướng, tiền tố địa chỉ ở nút TRÊN | Ở lại, dù website của nhánh đang hiện nhờ |
| Tên hiển thị của người bình luận, sổ đồng ý của `privacy`, mọi cài đặt | Ở lại |
| Mục cần xem lại, kể cả mục đã nói không sao (`moderation`) | Đi theo bản ghi của nó. Bản ghi ở nút gốc được chép sang (danh mục dùng chung…) thì khách mới tự mở mục, không mang theo quyết định "không sao". Từ khoá của cửa hàng, từ mặc định đã tắt: chép sang. Bên nhận tự quét lại một lượt. Điều AI đã báo đi theo bản ghi; khoá và cài đặt AI ở lại (gộp cũng không sang) |
| Đợt bản tin đang gửi hay đã hẹn | Đi, nhưng dừng chờ người xem: người nhận đồng ý với người gửi cũ |

### TÁCH: trước

1. Chạy thử (`--dry-run`), sửa hết xung đột và đọc cảnh báo. `taken`: nhánh khác của cùng khách đã tách vào database đó và hai bên dùng chung một ảnh
   hay tài khoản; chọn database khác.
2. Gói dịch vụ mặc định của khách mới phải có `content`, `menus`, `engage`, `catalog`, `customers`, `inventory`, `orders`, `promotions`, `shipping`, `moderation`. Bản chạy thử không báo khi thiếu.
   Thiếu thì dòng vẫn sang đủ, nhưng các việc phải làm ngay sau khi tách không chạy: module đang tắt không nghe được event nào. Thêm module vào gói sau đó thì `catalog` tự làm bù trong vòng một giờ (Module `catalog`, "Khi module từng tắt"); thứ đang bị ẩn vì pháp lý thì ẩn ngay
   từ yêu cầu đầu tiên, không đợi làm bù. Các module còn lại, trừ `engage` ở dòng dưới, không hứa như vậy: thêm đủ TRƯỚC khi tách.
   Riêng `engage` còn một việc phải làm ngay khi dữ liệu vừa sang (bỏ email ở bản chép của danh sách không gửi, dừng đợt bản tin đã hẹn): thiếu module thì email mất ở lượt dọn đêm đầu tiên, không ai ở khách mới đọc được trong lúc chờ; phần còn lại làm
   trong vòng một giờ sau khi thêm module vào gói.
3. Ghi lại những thứ ở nút trên mà website của nhánh đang hiện nhờ: menu, vị trí và banner, trang chung, chuyển hướng (dòng "ở lại" trong bảng).
4. Ghi lại tiền tố địa chỉ website của nhánh đang dùng (`GET /content/addresses?site=…`).
5. Bài, hồ sơ tác giả, menu lưu từ trước bản này: ảnh chỉ đi theo khi đã GẮN vào bản ghi. Người có `files.manage` đăng lại bài có ảnh của người khác,
   lưu lại hồ sơ tác giả có ảnh, và sửa một mục bất kỳ của menu có ảnh.
6. Khách có nối bản tin với một mục đích của `privacy`: người đăng ký từ TRƯỚC khi nối mà đã rút đồng ý ở `privacy` thì ghi lời từ chối vào bản tin
   (`POST /engage/newsletter/refusals`), vì sổ kia không sang.
7. `catalog`: ghi lại tiền tố địa chỉ (`GET /catalog/addresses`), món ở nút trên trong combo của nhánh (`GET /catalog/bundles?product_id=…`), và giấy tờ ở nút
   trên mà hàng của nhánh đang dựa vào (`GET /catalog/documents`). Chạy thử báo `unique` ở `catalog_attribute`: nút trên và nhánh có hai thuộc tính CÙNG MÃ mà hàng của
   nhánh dùng cả hai; bỏ giá trị của một trong hai khỏi các sản phẩm của nhánh rồi chạy lại.
8. `promotions`: ghi lại chương trình ở nút trên đang chạy ở nhánh (`GET /promotions/units/{org_id}/programs`): sau khi tách, mã của chúng không còn dùng được ở nhánh.
   Đã hứa với người mua thì lập chương trình tương đương ở khách mới, với mã khác nếu còn định gộp về.
9. `inventory`: nhận hay huỷ hết phiếu chuyển giữa kho của nhánh và kho ở lại (`GET /inventory/transfers?status=in_transit`), giải quyết các phiếu lệch, và đóng đơn mua của nhánh có hàng thuộc nút TRÊN
   (sản phẩm đó ở lại, khách mới không nhận được nó).
10. Một nút đã tách rồi gộp về thì không tách lại đúng nút đó được (core từ chối vì khách cũ của nó còn trong sổ): tách một nút khác ở trên hay dưới nó.

### TÁCH: sau

1. Tạo người quản trị của khách mới.
2. Đặt `content.*` ở khách mới: địa chỉ website, ngôn ngữ, và ĐÚNG tiền tố đã ghi ở bước 4 trước đó. Muốn đổi tiền tố thì đổi sau: địa chỉ cũ mới
   chuyển hướng. Bỏ website của nhánh khỏi `content.sites` ở khách cũ.
3. Đặt `engage.*`: bật bình luận, người gửi bản tin, trang xác nhận và trang lựa chọn.
4. Tạo lại menu, vị trí, trang chung đã ghi ở bước 3.
5. Xem các đợt bản tin đã dừng (`engage.newsletter_tenant_changed`) rồi gửi tiếp hoặc huỷ.
6. Địa chỉ chặn tay (`manual`) hay hỏng (`hard_bounce`) ghi ở nhánh đã đi: khách cũ còn muốn chặn thì ghi lại ở đó (`POST /engage/newsletter/blocked`).
   Lời từ chối của chính người nhận thì khách cũ vẫn nhớ, không phải làm gì.
7. Người đăng ký qua mục đích của `privacy` chưa nhận thư ở khách mới (`no_consent`) tới khi họ xác nhận lại. Muốn dùng mục đích thì lập mục đích, công bố
   thông báo và xin đồng ý từ đầu.
8. `catalog`: đặt lại `catalog.*` (tiền tệ bán, tiền tố đã ghi, website), nộp giấy tờ của cơ sở mới (hàng đang bán mà thiếu giấy thì ngừng bán ở lượt kiểm đầu, trong vòng một giờ, trừ khi máy chủ đặt `APP_CATALOG_RULES_GRACE_DAYS`; xem
   `GET /catalog/sale-issues`), thay món ở nút trên trong combo. Danh mục mà cha ở một nhánh KHÁC (nút của nó từng dời chỗ) thì lên cấp một và bị ĐỂ ẨN, vì khách mới không biết cha nó
   có đang ẩn không: xem lại rồi đặt `visible: true`.
9. `customers`: đặt lại `customers.*` (thu ngày sinh, giới tính, số giấy tờ), gắn lại bảng giá cho nhóm chép từ nút trên và cho hạng. Chương trình khách hàng thường xuyên: soạn bộ quy tắc mới với tên, địa chỉ, điện thoại của doanh nghiệp mới
   (bản chép còn nêu doanh nghiệp cũ), bắt đầu từ ngày mai. Tài khoản người mua ở lại khách cũ (core), nên ở đây họ lập tài khoản mới và có hồ sơ thứ hai. Để họ thấy lại điểm và địa chỉ:
   kiểm đúng người, gỡ tài khoản cũ khỏi hồ sơ cũ (`DELETE /customers/{id}/account`), rồi gộp hồ sơ cũ vào hồ sơ mới (`POST /customers/{id}/merge`). Đừng xoá hồ sơ cũ: điểm mất theo.
10. `orders`, làm NGAY: đặt lại cách bán ở nút gốc mới (hướng dẫn chuyển khoản, các thời hạn, cách làm tròn thuế) và cách giao, vì đơn chuyển khoản đang chờ mất hướng dẫn mà hạn trả tiền vẫn chạy; gia hạn (`/extend`) các đơn đó.
    Đặt lại trang xem đơn `orders.link.guest_order`. Xem danh sách đơn chờ: đơn đặt trong vài phút trước khi tách không có tin báo. Đơn mà kho giữ hàng cho nó ở lại thì báo thiếu trong vòng 15 phút (`stock=short`): nhập hàng rồi
    giữ lại, hay huỷ và hoàn tiền. Hàng của các đơn đã đi mà nay quay về: nhập kho bằng tay nếu kho đã xuất nó, hay một trong các kho đó, ở lại khách cũ. Ở khách cũ: bấm giao thử hay chờ một tuần thì đơn lấy hàng ở kho vừa đi mới hiện thiếu.
11. `promotions`: mức giảm tối đa, số mã và thương nhân đặt ở các nút trên đã được chép xuống nút gốc mới, nên chương trình của nhánh chạy tiếp đúng giới hạn cũ. Xem lại cho đúng doanh nghiệp mới (tên, địa chỉ,
    điện thoại hiện cho người mua); gắn lại nhóm khách của chương trình nhắm vào nhóm ở nút trên không được chép sang.
12. `shipping`: lập lại cách giao và nơi gửi trước đó dùng của nút trên, rồi làm mục "Sau khi tách" ở Module `shipping`. Trước khi tách và trước khi gộp cũng có việc, ghi ở đó.
13. `inventory`: phiếu chuyển lỡ còn trên đường thì làm mục "Tách, gộp khách" ở Module `inventory`. Tiền tệ bán (`catalog.currency`) đặt ở việc 8 cũng là tiền ghi giá vốn: đặt đúng trước khi nhập hàng.

### GỘP: trước

0. **Không gộp hai nhánh từng tách từ CÙNG một khách vào một khách THỨ BA.** Mỗi nhánh mang một bản chép của danh mục, thương hiệu, thuộc tính, chuyên mục… ở nút trên cũ, cùng ID; core giữ bản tới trước, bản đó nằm ở nút của nhánh kia, nên website của nhánh tới sau không còn danh mục, thương hiệu, bộ lọc.
   Gộp từng nhánh về khách cũ của nó, rồi gộp cả khách đó vào khách thứ ba. Bản chạy thử báo `catalog.merge_shared_rows_elsewhere` kèm số dòng khi gặp: dừng lại. Lỡ gộp rồi thì lập lại các danh mục, thương hiệu, thuộc tính ở nút của nhánh tới sau và gắn lại hàng.
   Riêng quy tắc bán và nhóm hàng theo luật thì `catalog` tự giữ đủ cho từng nhánh, nên hàng có giới hạn tuổi hay bị cấm không bán sai. Từ khách thứ ba tách tiếp nhánh đó ra rồi gộp về khách GỐC thì bản tự giữ nằm cạnh bản của nút trên, cùng nội dung: không hại lúc này, nhưng sau này gỡ quy tắc ở nút trên thì phải gỡ cả ở nhánh (`GET /catalog/rules`).
   Chuyên mục, thẻ, tác giả của `content` cũng không mất: chúng tự lên nút chung gần nhất của hai nhánh ("GỘP: sau" mục 4).
1. Gộp nhiều nhánh từng tách ra khỏi nhau: gộp nhánh trên trước nhánh dưới, không thì dòng chặn của nhánh trên bị thay bằng bản chép (mất email, ghi chú).
   Chạy thử. Slug, địa chỉ chuyển hướng, khoá form, khoá danh sách bản tin, hồ sơ tác giả của cùng một tài khoản mà hai bên cùng có thì báo `unique` và lượt
   không chạy, không ghi đè gì: đổi ở một bên. Báo ở `engage_newsletter_blocked` thì xoá dòng đó ở khách SẮP GỘP (tìm theo email ở
   `POST /engage/newsletter/blocked/search`): dòng của khách nhận chặn cả khách nên không lời từ chối nào mất. Báo ở `content_term_text` hay
   `content_term_seo` (chuyên mục có từ trước bản này, dùng chung, một bên đã bỏ một ngôn ngữ rồi thêm lại): bên kia cũng bỏ ngôn ngữ đó rồi thêm lại.
   `content`, đọc cảnh báo của bản chạy thử: `content.merge_shared_terms_kept` là số bản dịch, SEO mà khách sắp gộp đã thêm hay đổi ở chuyên mục dùng chung và sẽ KHÔNG sang, chép tay thứ còn cần sang khách nhận;
   `content.merge_shared_rows_lifted` là số chuyên mục, tác giả sẽ lên nút chung (xem "GỘP: sau"); `content.merge_erased_authors_left_out` là số hồ sơ khách nhận đã xoá theo yêu cầu nên không sang;
   `content.merge_erased_authors_kept` là số hồ sơ khách sắp gộp đã xoá theo yêu cầu mà khách nhận còn giữ: hỏi lại yêu cầu đó có gửi cho cả hai không, có thì xoá ở khách nhận.
   `content.merge_old_addresses_dropped` là số địa chỉ cũ của chuyên mục sẽ không sang vì khách nhận từng dùng đúng địa chỉ ấy cho một chuyên mục khác (mỗi địa chỉ chỉ dẫn tới một nơi).
   Gộp không kiểm địa chỉ của bài đang bị ẩn vì lý do pháp lý: hai bên có bài bị ẩn thì mở lại địa chỉ của chúng sau khi gộp, phải vẫn là 451.
   Từ chối với `content.merge_terms_too_deep`: ghép hai cây lại thì có chuyên mục sâu quá 5 cấp; dời nó lên cao hơn ở một bên rồi gộp.
2. Website của khách NHẬN: khai trong `content.sites` của khách nhận và cho website gửi `site`, hay gắn tên miền với nút. Phải làm TRƯỚC, vì website không
   nêu `site` hiện nội dung của CẢ khách, tức cả bài đã đăng vừa gộp vào. Bản nháp không hiện ở đâu.
3. Ghi lại cài đặt `content.*`, `engage.*`, `catalog.*` của khách SẮP GỘP: chúng không sang. Slug sản phẩm, danh mục, thương hiệu, SKU, mã vạch hai bên cùng có thì cũng báo `unique`.
   `customers`: một tài khoản có hồ sơ ở cả hai bên cũng báo `unique`. GỠ TÀI KHOẢN khỏi hồ sơ ở khách sắp gộp (`DELETE /customers/{id}/account`), ghi lại ID của nó, rồi gộp hai hồ sơ SAU khi gộp khách thuê
   ("GỘP: sau" mục 6). Đừng xoá hồ sơ nào: điểm, hạng và chi tiêu tính hạng mất theo, cộng tay lại thì sai hạn của điểm và mất hạng. Hai bên cùng có một email hay số điện thoại thì không chặn (xem "GỘP: sau").
   `promotions`: hai bên cùng có một mã giảm giá thì báo `unique` ở `promotions_code`. Bỏ mã đó ở một bên (`DELETE /promotions/codes/{id}`, được cả khi chương trình đã đóng), rồi gộp; cần thì đặt mã khác.
4. Như bước 6 của "TÁCH: trước", cho khách sắp gộp.
5. `shipping`: xử lý hết kiện đang đặt, đang huỷ ở hãng, và xem lại bảng phí nếu khách sắp gộp còn dùng bảng của `orders` (mục "Người vận hành, trước khi tách / gộp" ở Module `shipping`).
6. `inventory`: hai bên cùng có một mã kho thì báo `unique` ở `inventory_warehouse`; đổi mã ở một bên rồi gộp. Gộp nhánh dưới trước nhánh trên (ngược mục 1) thì nhà cung cấp dùng chung rơi về nút dưới, các
   kho khác không chọn được nó nữa: lập lại nhà cung cấp ở nút trên.
7. `engage`: hai nhánh từng tách từ cùng một khách mà nay cùng gộp vào một khách THỨ BA thì mỗi nhánh mang một bản chép, cùng ID, của các lệnh đặt ở nút trên. Core coi đó là một dòng và giữ bản sang trước, nên nhánh gộp SAU không còn lệnh đó ở nút của nó.
   Trước khi gộp nhánh thứ hai, ở nhánh đó: gỡ rồi đặt lại các lệnh chặn bình luận do nút trên đặt (`GET /engage/comment-blocks`; đặt lại thì hạn tính từ hôm nay). Danh sách không gửi không cần làm gì: nó có hiệu lực trong cả khách, một dòng là đủ. Gộp về đúng khách cũ cũng không cần.
8. `catalog`: khách nhận đã xoá sớm nguyên văn của một lệnh ẩn theo yêu cầu (`GET /catalog/restrictions`, `content_erased_at`) mà khách sắp gộp còn giữ bản chép của lệnh đó: xoá ở khách sắp gộp trước, không thì nguyên văn quay lại.

### GỘP: sau

1. Website của khách VỪA GỘP: khai trong `content.sites` của khách nhận, với nút mà khách đó trở thành và tiền tố đã ghi. Chỉ làm được SAU khi gộp, vì
   trước đó nút chưa có.
2. Xem các đợt bản tin của khách vừa gộp, đã dừng như khi tách; đợt của khách nhận chạy tiếp.
3. Danh sách không gửi có hiệu lực trong cả khách, nên nay chặn thư của cả hai bên, kể cả địa chỉ khách nhận đã bỏ chặn trong lúc tách mà khách vừa
   gộp còn chặn. Cố ý: thà thiếu một thư. Muốn gửi lại thì bỏ chặn lần nữa.
4. Chuyên mục, tác giả, danh mục, thương hiệu, thuộc tính, quy tắc hai bên cùng có (chép từ một lần tách trước) thì giữ bản của khách nhận. Giá trị thuộc tính của sản phẩm thì theo
   sản phẩm.
   Chuyên mục, thẻ của `content` hai bên cùng có thì giữ TRỌN bản của khách nhận: tên, mọi ngôn ngữ, SEO, địa chỉ cũ. Khách vừa gộp đã đổi địa chỉ chuyên mục đó trong lúc tách thì địa chỉ ấy thành 404: lập chuyển hướng tay nếu còn người vào.
   Khách nhận đang để chuyên mục, tác giả dùng chung ở một nhánh khác (hai nhánh từng tách ra khỏi nhau cùng gộp vào một khách thứ ba) thì chúng, cùng các chuyên mục trên chúng, lên nút chung gần nhất của hai nhánh để bài hai bên đều còn. Từ đó chỉ người có quyền ở nút đó sửa được.
   `catalog`: chữ và SEO của danh mục ở một ngôn ngữ mà chỉ khách vừa gộp có thì vẫn sang (dòng chữ đó khách nhận chưa có), nên website có thể có thêm trang ở ngôn ngữ ấy: xem lại danh mục dùng chung. Từ đồng nghĩa mà khách nhận đã xoá trong lúc tách thì sống lại nếu khách vừa gộp còn giữ: xoá lần nữa.
   Hàng vừa sang nay theo cả quy tắc bán ở các nút trên nó: được xét lại trong vài phút, thiếu gì thì ngừng bán (`GET /catalog/sale-issues`).
5. `promotions`: hai khách cùng có chương trình ở nút gốc thì chương trình của khách vừa gộp chỉ áp dụng ở nút mà khách đó trở thành. Lượt của đơn đã huỷ ở khách kia tự trả trong vài phút.
6. `customers`: điểm sang nguyên giá trị, quy tắc và hạng theo khách nhận: báo cho hội viên vừa sang. Người có ở cả hai bên thành hai hồ sơ nghi trùng. Lượt kiểm 07:30 sáng hôm sau đánh dấu và báo người gộp được; hồ sơ của khách nhận giữ email và số, nên hồ sơ CÒN tài khoản của khách vừa gộp mà email trùng thì về "chưa kiểm": xoá theo email chỉ gỡ email ở đó, nhân viên gộp hai hồ sơ rồi xác nhận lại. Người đã gỡ tài khoản ở "GỘP: trước": gộp hồ sơ ID đã ghi VÀO hồ sơ còn tài khoản (`account_verified: true`), điểm sang đúng hạn từng khoản, chi tiêu cộng lại để xét hạng.
7. `moderation`: từ khoá, nhóm từ đã tắt của khách nhận giữ nguyên; của khách vừa gộp KHÔNG sang. Muốn dùng tiếp thì xuất file từ khoá ở khách sắp gộp TRƯỚC khi gộp (`moderation.keywords`), gộp xong nhập vào khách nhận (`POST /moderation/keywords/import`), rồi tắt lại nhóm nào cần tắt. Dữ liệu vừa sang tự được quét lại theo từ khoá của khách nhận.
8. `promotions`: hàng cấm khuyến mại do khách vừa gộp khai vẫn theo nút của nó; phần chép từ nút trên lúc tách thì bỏ, nút trên nói thay; trừ khi khách đó đã lưu lại cài đặt từ lúc tách: phần chép khi đó là của chính nó, không cần nữa thì gỡ ở nút của nó.
9. `shipping`: đổi khoá ký hay địa chỉ nhận tin ở trang của hãng (mục "Sau khi gộp" ở Module `shipping`), và xem lại phí của các vùng hai bên cùng có.

### Link trong thư cũ

- Huỷ một chạm, trang lựa chọn, link xác nhận gửi trước khi tách hay gộp vẫn chạy, ở tên miền website lẫn địa chỉ chung của máy chủ, tới đúng khách
  đang giữ dữ liệu. Khách đó đang bảo trì thì trả 503 để hộp thư gọi lại, không trả "link sai".
- "Từ chối mọi bản tin" từ một lá thư gửi trước khi tách là với NGƯỜI GỬI lá thư đó (NĐ 91/2020/NĐ-CP Điều 20): ghi ở cả khách cũ và khách mới.
  Người gửi đã gộp vào khách khác thì khách nhận nó làm phần của người gửi. Khách cũ không còn đăng ký nào của người đó vẫn ghi một dòng nhật ký, gửi thư báo của mình và rút đồng ý ở `privacy`. Khách khác chỉ được báo để thôi gửi (nhánh tách ra sau lá thư) thì chỉ có HMAC, không nhận email.

### Vì sao, và giới hạn còn lại

- **Menu, vị trí ở nút trên không chép:** không dòng nào của nhánh trỏ tới chúng nên không biết cái nào cần; chép hết (`binding_below`) thì trùng khoá
  với menu `header` riêng của nhánh và chặn cả lượt tách. Tiền tố địa chỉ cũng vậy, và người vận hành không có lệnh xoá dòng trùng.
- **Lùi `m0004` của `customers`** là mất dấu email, số chưa ai kiểm ở hồ sơ đã gỡ tài khoản, dấu do máy ghi và dấu từng có tài khoản; nâng lại thì chúng được coi là đã kiểm, nên yêu cầu xuất hay xoá theo email có thể
  trúng trọn hồ sơ của người từng gõ nhầm email đó. Chỉ lùi khi chưa gỡ tài khoản nào; đã lùi thì nhân viên xem lại email, số của các hồ sơ đã gỡ trước khi trả lời yêu cầu về dữ liệu cá nhân.
- **Lùi migration sau lượt tách đầu tiên:** lùi `m0006` của `engage` là mất sổ khách cũ, HMAC của người đã từ chối rồi xoá dữ liệu không còn khớp: đừng lùi. Lùi
  `m0007` của `engage`, `m0031` của `content` báo lỗi khi hai khách trong một database cùng giữ một dòng chép. Lùi `m0033` của `content` là mất sổ hồ sơ tác giả đã xoá theo yêu cầu:
  gộp một khách còn bản chép thì hồ sơ đó trở lại, đừng lùi khi còn khách từng tách ra.
- `created_by`, người viết bình luận… giữ ID tài khoản của khách cũ. Tài khoản đó xoá ở khách cũ (và không còn ở khách nào) thì lượt dọn mỗi đêm của core cũng dọn ở khách mới: xem mục "Vận hành". Tài khoản liên kết của hồ sơ tác giả thì không (người ta gõ vào, module không nêu): khách mới tự xử lý yêu cầu gửi tới mình.
- Menu của nhánh trỏ tới một chuyên mục ở nút trên mà không bài nào của nhánh gắn: chuyên mục đó ở lại, website bỏ qua mục menu. Mục trỏ tới hàng hoá (`catalog`) cũng vậy: hàng của
  nhánh đi cùng và giữ ID nên mục vẫn đúng; danh mục, thương hiệu ở nút trên mà hàng của nhánh đang dùng được chép sang với ID cũ nên mục cũng đúng; sản phẩm, bộ sưu tập ở nút trên ở lại
  thì mục khuất, gộp về thì hiện lại. Mục không bị xoá, người sửa menu của khách mới tự bỏ.
- Bản chép của lệnh chặn bình luận mang nguyên lý do đã ghi sang khách mới: người quản lý ở đó cần biết vì sao đang chặn.
- **Chữ và SEO của chuyên mục / thẻ, chữ của danh mục sản phẩm có ID suy ra từ (bảng, chuyên mục, ngôn ngữ)**, không sinh ngẫu nhiên (`twin_id.rs`, ngoại lệ của luật UUIDv7): sau khi tách hai
  bên có thể cùng thêm một ngôn ngữ cho chuyên mục dùng chung, và chỉ cùng ID thì lúc gộp mới là "cùng một dòng" chứ không phải xung đột. Sửa chữ thì giữ ID cũ.
- Người vừa báo vi phạm một bình luận trước khi tách có thể báo lại một lần nữa.
- **Bản tin đã trao cho `mail` mà chưa ra lúc tách thì không ra nữa**, dù số liệu của đợt ở khách mới ghi "đã gửi": thư nằm ở hàng đợi của khách cũ, và khi hỏi lại lần cuối thì người nhận đã sang khách khác. Thường chỉ có thư đang chờ gửi lại vì máy chủ thư lỗi hay chờ nhịp gửi.
  Muốn không sót thì tạm dừng đợt, chờ hàng đợi `mail` hết rồi hãy tách.

## Crate dùng chung `modules-common`

Chủ dự án duyệt gom, 24/12/2026. Không xin core vì gắn với quy ước website của repo này.

- **Chỗ đặt:** `modules-common/` ở gốc repo, ngoài `modules/`: `cargo autoxide check modules` tìm module trong thư mục đó, còn crate này không có
  `Manifest`. Vì lệnh không đọc nó nên luật của core không tự chạy ở đây; clippy, test và người xem lại giữ các luật dưới.
- **Được vào:** thứ từ hai module trở lên cần với CÙNG luật, chỉ dựa trên phần ổn định của kernel. Hai đoạn giống nhau mà luật khác thì để nguyên.
- **Không được vào:** bảng, route, permission, event, migration; phụ thuộc vào một module; khái niệm của một ngành; mã lỗi và câu gửi cho client.
  Lý do của điều cuối: bản dịch nằm trong `locales/vi.json` của module, luật `i18n` của core chỉ đọc mã nguồn module (câu dời sang đây thì
  thiếu bản dịch mà không ai báo, còn bản dịch cũ bị báo thừa), và hai module đăng ký cùng mã với chữ khác nhau thì server không khởi động. Hàm ở
  đây trả kết quả, hoặc nhận sẵn lỗi của bên gọi.
- **Đồ thử `people_check`** (`#[doc(hidden)]`, chỉ test gọi): soát TỪNG cột giữ ID người của một module có được `PersonalData::people` nêu và có thôi được nêu sau `auth.user_deleted` không. Ở đây vì tám module cần cùng một luật, và quên một cột thì không test nào khác đỏ.
- **Đang có:** `contact` (đưa email, số điện thoại về một dạng), `caller` (ai đang gọi, phiên của chính họ), `slug` (ký tự, làm từ tiêu đề, đuôi `-2`), `csv` (đọc file CSV gửi trong request, ghi file có chặn công thức; câu lỗi ở module), `text` (bỏ dấu), `languages` (mã ngôn ngữ, đọc biến môi trường và cài đặt theo khách), `scope`
  (nút nhìn thấy được, 404 / 403 / nút khoá). `scope::Unit` gắn sẵn quyền ĐỌC của loại dữ liệu để chỗ gọi không truyền nhầm nó với quyền
  đang đòi. Module mới khai một hằng `Unit` rồi gọi thẳng; bốn module cũ giữ `scope.rs` mỏng để không phải sửa hơn một trăm chỗ gọi.
- **Để nguyên vì khác luật, dù trông giống:**

  | Thứ | Khác ở đâu |
  | --- | --- |
  | Cách đọc mã ngôn ngữ trong cấu hình | `content` giữ nguyên cách viết (`EN` là sai, `en-us` khác `en-US`); `menus`, `catalog` đưa về dạng chuẩn. Chọn bằng `ListRule` |
  | Số ngôn ngữ tối đa | `content`, `menus` 50; `catalog` 20. Sitemap của `catalog` xếp cố định 2000 mục mỗi tệp, mỗi mục một link cho mỗi ngôn ngữ, thẻ dài tới 640 byte: thương hiệu có trang ở mọi ngôn ngữ nên 20 thì dưới 27 MB, 50 thì khoảng 65 MB, quá trần 50 MB của chuẩn. Tên tuỳ chọn, bản dịch mỗi bản ghi cũng tối đa 20. Muốn nâng thì chia tệp theo số ngôn ngữ như `content` trước |
  | Ngôn ngữ của form (`engage`) | Theo `i18n::canonical_locale` của kernel: nhận cả `en_us`, chặt hơn về phần sau ngôn ngữ. Bản tin chỉ có `vi`, `en` |
  | Ngôn ngữ của một website | `content` thu hẹp theo `content.sites`; `menus` thu hẹp theo câu trả lời của `content` và có thứ tự rơi về |
  | Ô tìm `q` | Cùng trần 100 ký tự, khác chỗ chặn chữ thô quá dài (`content` 400 ký tự, `catalog` 1600 byte) |
  | Cột tìm kiếm | `content` luôn hai dòng (tiêu đề, tóm tắt); `catalog` bỏ đoạn trống |
  | Khoá bản tin, vị trí menu, khoá form | Không phải slug: độ dài khác, có loại nhận `_` |
  | Ký tự ẩn bị cấm | Mỗi module một danh sách khác nhau |
  | Đọc form khi không có quyền đọc ở đâu cả | `engage.forms` trả 404, chỗ khác 403. Dùng `Unit::require_at` thay cho `scope::read` |
  | Đọc giấy tờ của `catalog` | Cũng 404 cả hai trường hợp, nhưng không hỏi quyền lần hai |
  | File CSV | `catalog` đọc bằng khung nhập của core, chỉ giữ phần chữ trong ô (`transfers/cells.rs`); phần xuất của form `engage` có bản ghi riêng từ trước, gom vào `csv` khi có dịp sửa file đó |
  | Quyền `_own` | Điều kiện "của mình" của `content` và `catalog` khác nhau |

- **Để nguyên vì chỉ một module có:** bộ nhớ đệm trong tiến trình (`menus/src/public_cache.rs`; `catalog/src/transfers/memory.rs` giữ kết quả của một lần nhập, không có
  hạn, không theo khách). Module thứ hai cần thì mới dời.

## Thư viện tiền `modules-money`

Core chỉ giữ bảng mã tiền tệ, không có kiểu tiền chung; phép tính tiền là MỘT thư viện ở repo này để mọi module tính và làm tròn giống hệt nhau; quy tắc làm tròn và thuế là dữ liệu có
ngày hiệu lực, chủ dự án duyệt trước khi chốt. (chủ dự án) Cách dùng và ví dụ số (mỗi ví dụ là một test): [`MONEY.md`](MONEY.md).

**Trạng thái:** chủ dự án duyệt cả bộ mặc định cho Việt Nam (chủ dự án, 26/12/2026). `catalog` đã dùng; `orders`, `promotions`, `finance` dùng cùng bộ này.

- **Chỗ đặt:** crate riêng ở gốc repo, không gộp vào `modules-common`, vì nó không kéo theo gì của module và có thể chuyển lên core. Từ kernel chỉ lấy `currency::Currency` và `time` (đều ổn định).
- **Lỗi:** kiểu riêng `MoneyError` có `code()` ổn định tiền tố `money.`, không phải `Error` của kernel: mã lỗi gửi client phải mang tên module và bản dịch nằm trong `locales/vi.json` của module
  (cùng lý do với `modules-common`). Bên gọi đổi sang lỗi của mình.
- **Số nguyên:** `i64` đơn vị nhỏ nhất, phép giữa chừng bằng `i128` / `u128`, làm tròn một lần ở cuối, tràn thì trả lỗi. Không có `+`, `-`, `<` cho kiểu tiền vì chúng không báo được khác tiền tệ hay tràn.
- **Chia tiền:** phần dư lớn nhất; dư bằng nhau thì phần nặng hơn trước, rồi phần đứng trước. Tổng các phần luôn bằng số gốc.
- **Hoàn tiền:** làm tròn đối xứng qua 0 nên hoàn cả đơn ra đúng số đã bán, trái dấu. Trả một phần dòng thì chia số ĐÃ LƯU của dòng bằng `Taxed::split`
  (chia giá gồm thuế và thuế, chưa thuế là hiệu), không tính lại từ giá và không chia riêng từng số trong ba số: từng món sẽ không còn khớp.
- **Thuế không có bước làm tròn** (kiểu dữ liệu không cho): tròn tiền thuế tới 100 đồng có thể làm thuế lớn hơn cả tiền hàng.
- **Ba kiểu không có tiền thuế** để riêng: không chịu thuế, không kê khai tính nộp, thuế suất 0%. Hoá đơn ghi khác nhau (mã `KCT`, `KKKNT`, 0%) và quyền khấu trừ thuế đầu vào của người bán khác nhau.
- **Mức thuế trong bảng phải có dấu `%`** (hay viết phân số): `8` trần bị từ chối vì sẽ thành 800%.
- **Đồng lẻ của giảm giá** giữa hai dòng bằng tiền rơi vào mức thuế thấp hơn, để tổng không phụ thuộc thứ tự dòng.
- **Test thuộc tính tự viết** (`src/tests/random.rs`, vài chục dòng, hạt giống cố định, 20.000 ca mỗi thuộc tính): core có `proptest` nhưng repo này thì chưa, và chỉ cần sinh số nguyên hay rơi vào biên.
- **Gồm thuế → chưa thuế → gồm thuế** (thuế suất tới 100%) lệch tối đa 1 đơn vị với hai cách "nửa". Cách có hướng cũng tối đa 1 khi chiều về làm tròn ngược chiều đi; làm tròn cùng một hướng cả hai chiều thì tối đa 2. Vì vậy lưu
  cả ba số, không tính ngược. Chưa thuế → gồm thuế → chưa thuế thì không lệch với hai cách "nửa".
- **`-p modules-money`** dựng lại khoảng 50 thư viện một lần (đo: clippy 1,5 phút, test 4 phút) vì tính năng khác cả workspace, như `modules-common`; `same-features.py` chỉ xét `modules/`.

### Quy tắc mặc định cho Việt Nam (chủ dự án, 26/12/2026; căn cứ do AI rà 26/12/2026)

Dữ liệu ở `modules-money/rules/vn.json`. "Lựa chọn" là thông lệ hay suy luận, không phải luật; chủ dự án đã duyệt cả các lựa chọn, đổi thì hỏi.

| Quy tắc | Mặc định | Căn cứ |
| --- | --- | --- |
| Mức thuế | 0%, 5%, 10%, "không chịu thuế", và từ 01/01/2026 "không kê khai, tính nộp" (doanh nghiệp, hợp tác xã mua nông sản chưa chế biến bán cho doanh nghiệp, hợp tác xã khác) | Luật 48/2024/QH15 Điều 5, Điều 9 (01/7/2025), sửa bởi Luật 90/2025/QH15 (01/7/2025), Luật 149/2025/QH15 (01/01/2026) [G] |
| Giảm thuế tạm thời | `vat.standard_reducible`: 8% tới hết 31/12/2026, từ 01/01/2027 là 10%. `vat.standard`: luôn 10%, cho hàng bị loại (viễn thông, tài chính, ngân hàng, chứng khoán, bảo hiểm, bất động sản, kim loại, khai khoáng trừ than, hàng chịu thuế tiêu thụ đặc biệt trừ xăng) | Nghị quyết 204/2025/QH15 Điều 1, 2; NĐ 174/2025/NĐ-CP Điều 1, 2 (01/7/2025 – 31/12/2026) [G]. Không gia hạn: Công văn 20931/BTC-CST ngày 22/12/2026 (đọc qua báo Nhân Dân 25/12/2026, chưa đọc bản gốc) |
| Ngày chọn mức thuế | Ngày ở Việt Nam (UTC+7) của lúc phát sinh thuế, không phải ngày đặt đơn. Hàng hoá: lúc giao. Dịch vụ: lúc làm xong, hay lúc thu tiền nếu thu trước (trừ tiền đặt cọc) | Luật 48/2024/QH15 Điều 8 khoản 1; NĐ 254/2026/NĐ-CP Điều 9 khoản 1, 2 (khoản 4: các trường hợp riêng) [G] |
| Giá trên hàng | Đã gồm thuế | Luật Giá 16/2023/QH15 Điều 29 khoản 1 [G] |
| Tách thuế khỏi giá đã gồm thuế | Chưa thuế = giá / (1 + thuế suất), làm tròn; thuế = phần còn lại | Công thức: Luật 48/2024/QH15 Điều 7 khoản 1 điểm k, Điều 11 khoản 1 điểm b; NĐ 181/2025/NĐ-CP Điều 9 khoản 2 [G]. Suy luận: dùng cho mọi giá bán lẻ đã gồm thuế, không chỉ hoá đơn ghi giá thanh toán |
| Tính thuế trên tổng của từng mức, rồi chia xuống dòng | `per_rate` | Lựa chọn: hoá đơn phải có "tổng số tiền thuế theo từng loại thuế suất" (NĐ 254/2026/NĐ-CP Điều 10 khoản 1 điểm đ; Phụ lục mục 5 điểm c) [G], nên con số ai cũng nhân lại được là con số ghi ra. Luật không cấm tính theo dòng, nên đây là MẶC ĐỊNH: cửa hàng đổi được sang `per_line` bằng cấu hình cho khớp nhà cung cấp hoá đơn điện tử của họ (`TaxMethod::parse`, `Policy::with_tax_method`). Cài đặt đó thuộc module tính đơn hàng (`orders` / `finance`); `catalog` không cộng thuế nên không có |
| Làm tròn tiền thuế | Nửa lên, tới 1 đồng | Tới đồng: các số TỔNG bằng đồng Việt Nam "làm tròn đến đồng", Quyết định 1233/QĐ-CT của Cục Thuế (27/8/2026) Phần I, định dạng dữ liệu kiểu số [C: bản PDF ở thuvienphapluat.vn]. Nửa lên: lựa chọn, không thấy văn bản nào nêu. Tương tự: khi dùng đơn vị tiền rút gọn, từ 5 trở lên thì thêm 1 (NĐ 174/2016/NĐ-CP Điều 4 khoản 6) [G] |
| Giảm giá trừ trước thuế | `before_tax` | Chiết khấu thương mại: giá tính thuế là giá đã chiết khấu, NĐ 181/2025/NĐ-CP Điều 14 khoản 2; khuyến mại bằng giảm giá: Điều 6 khoản 2, CHỈ khi đã đăng ký hoặc thông báo đúng luật thương mại; không thì tính thuế như hàng biếu, tặng [G, văn bản hợp nhất 67/2026/VBHN-NĐ-BTC]. `promotions` phải kiểm điều kiện này. Từ 26/6/2026 (NĐ 239/2026/NĐ-CP) giảm giá, tặng kèm, phiếu mua hàng không còn thủ tục thông báo hay đăng ký nào, nên điều kiện này đạt khi giữ đúng hạn mức (suy luận; do AI rà 26/12/2026, xem mục Module `promotions`) |
| Làm tròn giảm giá phần trăm | Nửa lên, tới 1 đồng, tính trên tổng các dòng được giảm | Lựa chọn |
| Đồng lẻ khi chia tiền | Phần có số dư lớn nhất; bằng nhau thì phần nhiều tiền hơn, rồi (khi chia giảm giá trong một đơn) mức thuế thấp hơn, rồi phần đứng trước | Lựa chọn |
| Làm tròn tiền mặt | Không làm tròn. Nếu đặt bước thì chỉ xuống | Lựa chọn. Chỉ xuống vì không được bán cao hơn giá niêm yết (Luật Giá Điều 29 khoản 3) [G] |

- **Sau thuế (`after_tax`)** dành cho khoản do bên khác trả (phiếu của sàn, của ngân hàng), khi giá bán của người bán không đổi. Suy luận: `promotions` phải xét từng loại phiếu.
- **Không làm:** thuế của hộ, cá nhân kinh doanh tính theo tỉ lệ trên doanh thu (và khoản giảm 20% của nó), thuế tiêu thụ đặc biệt, thuế bảo vệ môi trường, giá tính thuế 0 của hàng tặng, mức thuế trước 01/7/2025:
  chưa module nào cần; `finance` thêm khi cần. Thành tiền từng dòng có số lẻ dưới một đồng (Quyết định 1233/QĐ-CT cho phép ở dòng) cũng không làm: mọi dòng tròn đồng. Trần giảm giá khi khuyến mại (TT 39/2025/TT-BCT): việc của `promotions`.
- **Tỉ giá** do bên gọi đưa. Hoá đơn ngoại tệ phải ghi tỉ giá theo Luật Quản lý thuế (NĐ 254/2026/NĐ-CP Phụ lục mục 8 điểm c): việc của `finance`.
- **Chưa kiểm:** TT 89/2026/TT-BTC (khai, nộp thuế) có quy tắc làm tròn riêng cho tờ khai không: việc của `finance`.
- **Mốc phải tra lại:** đầu tháng 01/2027 (có nghị quyết giảm thuế mới không); khi nối nhà cung cấp hoá đơn điện tử (họ tính lại thuế theo dòng hay theo mức, lệch mấy đồng thì từ chối).
- **Nguồn đã đọc (bản gốc):** Luật GTGT hợp nhất 12/VBHN-VPQH (có Nghị quyết 204) và 114/VBHN-VPQH (tới Luật 09/2026/QH16; so với bản trước, Điều 7, 8, 9, 11 không đổi, Điều 5 chỉ đổi khoản 25 về mức doanh thu của hộ kinh doanh): congbao.chinhphu.vn/van-ban/`van-ban-hop-nhat-so-114-vbhn-vpqh-469597.htm`,
  datafiles.chinhphu.vn/cpp/files/vbpq/2026/02/`12-vbhn-vpqh.pdf`; NĐ 174/2025: congbao `nghi-dinh-so-174-2025-nd-cp-45374.htm`; NĐ 181/2025 hợp nhất tới NĐ 421/2026: xaydungchinhsach.chinhphu.vn, 67/2026/VBHN-NĐ-BTC;
  NĐ 254/2026 (thay NĐ 123/2020, NĐ 70/2025 từ 01/7/2026) và TT 91/2026/TT-BTC: Công báo số 402 và 464 năm 2026; NĐ 174/2016: congbao `nghi-dinh-so-174-2016-nd-cp-21879.htm`; Luật Giá hợp nhất 25/VBHN-VPQH.

## Module `content`

- **Địa chỉ chuẩn hoá Unicode NFC** (`redirects_check::normalize_path`, dùng cho nguồn / đích trong site của chuyển
  hướng và cho `/public/resolve`): "é" gõ liền hay gõ rời là một địa chỉ. Slug của bài, trang, chuyên mục, tác giả chỉ
  nhận `a-z0-9-` nên vốn đã một dạng. Không có migration dữ liệu (chưa phát hành). Thư viện `unicode-normalization` là
  bản kernel của core đã dùng.
- **Quy ước địa chỉ công khai (chủ dự án, 23/12/2026; `addresses.rs`):** bài viết `/bai-viet/<slug>`, chuyên mục `/chuyen-muc/<slug>`, thẻ
  `/the/<slug>`, trang `/<slug>` (trang con theo cây). Ngôn ngữ mặc định không có tiền tố, ngôn ngữ khác thêm `/<mã>` đứng trước.
  Thay mặc định cũ `/blog` (chưa phát hành). Slug chuyên mục phẳng, không ghép chuyên mục cha.
  - **Ba tầng cho mỗi tiền tố:** website (`post_prefix`, `category_prefix`, `tag_prefix` trong `content.sites`) → khách (`content.post_prefix`,
    `content.category_prefix`, `content.tag_prefix`) → chương trình (`APP_CONTENT_POST_PREFIX`, `APP_CONTENT_CATEGORY_PREFIX`,
    `APP_CONTENT_TAG_PREFIX`). Chỉ bài viết được không có tiền tố (`/`): `/<slug>` của chuyên mục sẽ lẫn với địa chỉ của trang.
  - **`path` và `href`:** mọi response công khai trả cả hai cho bài, bản dịch, chuyên mục, thẻ, chuyển hướng (`location` / `href`). `path` không
    có tiền tố ngôn ngữ (như trước), `href` có: đặt thẳng vào link. Menu trả `href` như vậy. Link người quản trị GÕ TAY (mục menu, banner,
    canonical) giữ nguyên như gõ; đích `/…` của chuyển hướng tay (phạm vi `site`) là địa chỉ trong ngôn ngữ của nó, `href` thêm tiền tố. Gõ sẵn tiền tố của
    chính ngôn ngữ đó (`/en/y`) thì lúc lưu bỏ đi, để hai cách gõ là MỘT đích và kiểm vòng không sót; dòng lưu từ trước còn mang nó thì đọc, kiểm vòng đều hiểu như nhau. Tiền tố của
    ngôn ngữ khác thì giữ.
  - **`resolve`** nhận cả chuyên mục và thẻ (`result: term`; chưa có bài đang đăng thì 404, cùng số câu truy vấn với slug không có). `locale` bỏ
    trống thì `path` là đúng địa chỉ người đọc gõ, ngôn ngữ lấy từ tiền tố của nó.
  - **Đổi tiền tố thì địa chỉ cũ TỰ chuyển hướng (301)**, không thì website mất thứ hạng tìm kiếm. Không viết lại dòng nào: bài, chuyên mục và
    chuyển hướng của chúng ghi địa chỉ sau tiền tố; bảng `content_prefix` (m0030) nhớ mỗi tiền tố từng dùng của mỗi nút, và `resolve` thử
    các tiền tố cũ SAU CÙNG (một câu, chỉ khi địa chỉ không khớp gì). Địa chỉ cũ của bài đã đổi slug, 410, 451 dưới tiền tố cũ cũng đúng. Ghi sổ ở
    hai chỗ: mỗi lần đăng (cùng transaction) và khi core báo cài đặt đổi (`kernel.setting_changed`): ghi tiền tố đang hiệu lực lúc đó. Không ghi: tiền tố đặt rồi đổi tiếp trong vài giây; đổi biến môi trường, hay cài đặt có từ trước m0030, mà khách
    chưa đăng gì từ khi có sổ này; nút không còn trong cây (nhánh đã tách, còn khai ở `content.sites`): dòng đó sẽ chặn việc gộp về. Vì vậy khai website của khách sắp gộp SAU khi gộp.
    Tiền tố cũ của website nào chỉ website đó (và website ở nút dưới) nhận.
  - **Đổi slug chuyên mục / thẻ thì địa chỉ cũ chuyển hướng như bài** (`terms_moved.rs`): cùng luật và cùng bảng chuyển hướng tự động, phạm vi mới
    `category` / `tag`, cột `term_id`. Xoá, hay bỏ một ngôn ngữ, khi trang đang hiện → 410. Chuyên mục chưa có bài không lộ: chuyển hướng của nó chỉ có
    tác dụng khi trang đích đang hiện, xoá nó không để lại 410. Tạo chuyên mục ở địa chỉ cũ của chuyên mục khác, hay đổi slug vào rồi ra khỏi đó: chưa
    có bài thì địa chỉ đó vẫn dẫn tới chuyên mục cũ. Có bài rồi mới đổi slug thì địa chỉ đi theo nó; riêng địa chỉ cũ của một chuyên mục còn
    hiện ở nút khác thì 409 `content.old_path_reserved` (mỗi địa chỉ chỉ một chuyển hướng, người đọc ở đó đang dùng): người quản lý cả khách xoá dòng đó trước.
  - **Tiền tố trùng:** ba tiền tố của một website phải khác nhau, đoạn đầu không là mã ngôn ngữ của khách; sai thì cả bộ của tầng đó bị bỏ, dùng tầng
    trên (website không hỏng vì cài đặt). **Lưu cài đặt mà làm ra chỗ sai thì bị từ chối** (`setting_guard.rs`, `SettingGuard` của core): cùng luật và mã lỗi với
    `POST /content/addresses/check` (422 `content.prefix_duplicate`, `content.prefix_is_locale`, `content.prefix_in_module`; 409 `content.prefix_is_page`), cộng 422 khi ngôn ngữ mặc định ra ngoài danh sách. Chỉ từ chối điều lệnh này làm hỏng, nên
    chỗ sai có từ trước vẫn sửa dần được. `check` còn để thử trước khi lưu. Bộ sai vẫn có thể có vì đổi cấu hình chương trình, tách / gộp khách, hay trang được đăng đúng lúc đang lưu: `GET /content/addresses` liệt kê quy ước, tiền tố cũ, chỗ sai của từng website (tool MCP cùng tên).
  - **Trang không được ở địa chỉ của một tiền tố hay dưới nó** (422 `content.path_is_prefix`: tạo, đổi slug, chuyển, dịch, và lúc ĐĂNG một bản nháp có từ trước khi tiền tố đó
    được đặt; cả trang con đi theo), xét tiền tố của mọi website trong khách. Lúc đăng chỉ kiểm khi địa chỉ đang đăng là mới hay đổi: trang đang hiện ở đó từ trước vẫn sửa và đăng lại được, và vẫn thắng bài viết ở cùng địa chỉ. Trang danh sách ở đúng `/bai-viet` là việc của giao diện.
  - **Địa chỉ của module khác trên cùng website (K13, `neighbours.rs`):** module có trang riêng (`catalog`) đăng ký với `content` lúc khởi động (`Content::keep_addresses`, trait `AddressOwner`), nên `content` hỏi được
    "ai đang dùng tiền tố nào" mà không phụ thuộc nó. Trang không vào được đó (422 `content.path_in_module`: như `path_is_prefix`, và cả lúc ĐĂNG một bản nháp có từ trước), `POST /content/addresses/check` từ chối tiền tố trùng, nằm trên hay
    nằm dưới tiền tố kia (422 `content.prefix_in_module`). Slug tự sinh thì tránh ra. Phía `catalog` và hai lệnh cùng lúc: mục "Địa chỉ và ảnh" của `catalog`.
  - Kiểm vòng chuyển hướng và giữ địa chỉ của bài đang bị ẩn xét mọi bộ tiền tố trong khách cùng lúc (địa chỉ là chung cả khách). Kiểm vòng không
    tính tiền tố CŨ: chỉ khép được vòng khi người quản trị sửa tay một chuyển hướng tự động của bài rồi đặt chuyển hướng tay từ đích của nó về địa
    chỉ dưới tiền tố cũ. Trình duyệt tự dừng; sửa một trong hai chuyển hướng là hết.
- **Ngôn ngữ theo từng website (chủ dự án, 23/12/2026):** mỗi website trong `content.sites` khai được `locales` và `default_locale`, là một phần của
  ngôn ngữ khách bật; không khai thì theo khách. Áp cho mọi endpoint công khai, sitemap, feed, hreflang, banner, tiền tố ngôn ngữ (mặc định của
  WEBSITE không có tiền tố), menu (rơi về ngôn ngữ mặc định của website) và bình luận.
  - Ngôn ngữ khách có mà website không phục vụ: 404 `content.public_locale_not_found` (cache ngắn như mọi 404), không phải 400 của ngôn ngữ khách chưa
    bật. Danh sách và feed cũng 404 chứ không rỗng: rỗng thì website tưởng ngôn ngữ đó có mà chưa có bài.
  - Website khai ngôn ngữ khách chưa bật: từ chối lúc lưu `content.sites` (422 `content.site_locale_not_enabled`). Khách tắt một ngôn ngữ mà website còn khai thì được: ngôn ngữ đó bị bỏ qua, báo ở `GET /addresses`.
    Mọi ngôn ngữ đều bị bỏ thì theo khách, để website không mất trắng.
    Sai dạng, hay mặc định ngoài danh sách: từ chối ngay lúc lưu.
  - Quản trị (tạo bài, dịch, chuyên mục) vẫn theo ngôn ngữ của KHÁCH: bài ở nút trên hiện ở nhiều website. Slug ở cấp đầu và tiền tố cũng xét mọi
    ngôn ngữ của khách.
  - Đổi ngôn ngữ mặc định (của khách hay website) dời địa chỉ của hai ngôn ngữ và KHÔNG tự chuyển hướng: hai ngôn ngữ có thể trùng slug nên địa chỉ cũ không nói
    được là của ngôn ngữ nào. Chọn trước khi mở website.
- **Slug ở cấp đầu không trùng mã ngôn ngữ** (`slug::TopLevel`): trang gốc, và bài viết khi khách không có tiền tố bài
  viết, không được lấy mã ngôn ngữ đang bật của khách (không phân biệt hoa thường) — website ghép tiền tố ngôn ngữ vào
  đầu địa chỉ. Kiểm khi tạo, đổi slug, tạo bản dịch, chuyển trang lên gốc: 422 `content.slug_is_locale`; slug tự sinh thì
  thêm hậu tố (`vi-2`). Không kiểm lại dữ liệu có sẵn khi khách bật thêm ngôn ngữ hay bỏ tiền tố bài viết.
- **Sitemap bỏ mục có `canonical_url` trỏ nơi khác** (cả trong hreflang). "Chính nó": trống; URL cùng scheme, host, đường dẫn
  với URL trong sitemap, hay đường dẫn `/…` bằng đường dẫn của URL đó (tính từ gốc tên miền như `href`, gồm tiền tố ngôn
  ngữ). Có query là nơi khác. Lọc trong ứng dụng nên một tệp con của sitemap index có thể rỗng khi cả khối trỏ nơi khác.
- **`canonical_url` trỏ chính mục đi theo địa chỉ của mục** (`canonical.rs`): địa chỉ nháp / đã đăng đổi (đổi slug, chuyển trang,
  đổi slug trang cha) thì canonical khớp đúng địa chỉ CŨ được viết lại cùng transaction, giữ dạng (đường dẫn hay URL đầy đủ).
  Bản nháp theo địa chỉ nháp, bản đã đăng theo địa chỉ đã đăng. Lưu SEO hay khôi phục phiên bản với canonical là địa chỉ cũ
  của chính mục (còn chuyển hướng tự động về nó) thì lưu địa chỉ hiện tại. Không chuẩn về rỗng lúc lưu: mục hiện trên nhiều
  website thì "địa chỉ ở website A" khác "chính nó" ở website B. Chỉ xét `content.site_url` và website trong `content.sites` thấy
  được mục; cùng đường dẫn ở tên miền khác là trỏ nơi khác, không đổi. Không event SEO riêng, không đổi thêm phiên bản. Giới hạn:
  website chỉ nhận diện theo tên miền (không khai `url` trong `content.sites`) thì canonical tuyệt đối tới nó không theo; đổi
  tiền tố, `site_url` hay ngôn ngữ mặc định cũng không viết lại canonical (địa chỉ cũ chuyển hướng, nhưng sitemap coi là trỏ nơi khác).
- **404 / 410 công khai** mang `Cache-Control`, `Vary` như 200 và ETag yếu từ mã lỗi + câu lỗi; theo RFC 9110 lỗi không
  bao giờ thành 304.
- **Nhiều website theo nút tổ chức (C16, m0013, `scope.rs`, `sites.rs`):**
  - Cột `org_id` (nút của cây tổ chức trong core) trên `content_entry` (mục), `content_term` (chuyên mục / thẻ),
    `content_author` (tác giả), `content_redirect` (chuyển hướng), `content_placement` (vị trí; banner thuộc website
    của vị trí nên không có cột riêng). Đó là những thứ một website (một nhánh tổ chức) tự biên tập: mỗi website có bài,
    chuyên mục, tác giả, chuyển hướng, banner riêng. `content_published`, `content_schedule`, `content_entry_ai` CHÉP
    nút của mục (chỉ lệnh chuyển nút đổi, cùng transaction) để danh sách công khai / lịch / chờ duyệt lọc theo nút bằng index, không
    phải đọc lại bảng mục. Bảng con của mục (phiên bản, SEO, bảng nối chuyên mục / tác giả, nhóm bản dịch) đi theo mục,
    không có cột riêng.
  - Dữ liệu của cả khách mang nút GỐC (`org_id = tenant_id`, `root_of`), không `NULL` như đề nghị ban đầu: luật của core
    ("tenant-level data carries `org_id = tenant_id`") và điều kiện lọc theo phạm vi của kernel (`Principal::scope`)
    không khớp dòng `NULL` — người có quyền "cả nhánh từ gốc" sẽ không thấy dữ liệu chung. Ý nghĩa giữ nguyên: gốc =
    toàn khách, mọi website thấy. Dữ liệu cũ được gán nút gốc trong m0013 (cột NOT NULL, mặc định UUID 0 chỉ để thêm
    cột, rồi `UPDATE … SET org_id = tenant_id`).
  - Quyền: mọi permission `content.*` thành `ScopedPermission` (cơ chế của kernel): grant ở nút X với tới dữ liệu của X
    và nút dưới (độ sâu `unit` / `subtree` / `tenant`; `own` như `unit` vì quyền theo người tạo của module là
    `content.write_own`). Handler chỉ chốt sớm `may_attempt`; service kiểm nút của dòng — đọc `require_at`, ghi
    `require_write_at` trong transaction (nút đang khoá → `org_frozen`), danh sách `principal.scope(…)` — nên REST và
    tool MCP cùng luật (gate `mcp-principal`). Dòng ngoài phạm vi đọc báo như không có (404), đọc được mà không ghi
    được thì 403. Dòng mới vào nút người gọi nêu (`org_id`), bỏ trống thì nút duy nhất họ được ghi (gốc khi có quyền cả
    khách; nhiều nút thì 422 `org_required`). Danh sách có index `(tenant_id, org_id, id)` (chờ duyệt:
    `(tenant_id, org_id, review_pending, entry_id)`; chuyên mục gốc `root=true`: index một phần `content_term_root_idx`
    `(tenant_id, kind, id) WHERE parent_id IS NULL`, m0022 — không đặt `parent_id` giữa khoá index vì PostgreSQL
    không dùng được thứ tự sau một cột `IS NULL`, phải sắp lại cho mỗi trang). Danh sách mục có thêm bộ lọc `org_id` (đúng một nút).
  - Người có quyền ở nút X KHÔNG thấy chuyên mục / tác giả của nút trên trong danh sách quản trị (đúng cơ chế của core:
    chỉ X và nút dưới), nhưng gắn được chúng vào mục của mình nếu biết id: luật gắn chỉ xét "thấy được từ nút của mục".
    Danh sách tác giả của bài (đọc lẫn đặt, REST lẫn tool) khi đó trả hồ sơ với `user_id: null`: website cũng hiện tên, giới
    thiệu, ảnh của tác giả, còn tài khoản đứng sau hồ sơ thì chỉ người đọc được hồ sơ mới thấy. `org_id`, ngày tạo / sửa vẫn trả
    (không phải dữ liệu về người, trường bắt buộc).
  - Luật gắn: mục ở nút X chỉ gắn chuyên mục / thẻ, tác giả của X hay nút trên nó (website của mục thấy được); chuyên
    mục cha phải ở nút của chuyên mục con hay nút trên; trang cha cùng nút với trang con (cây trang và địa chỉ thuộc một
    website); bản dịch luôn cùng nút với mục gốc; chuyển hướng tự động mang nút của mục. Thứ của nhánh khác báo như
    không có (không lộ là có). Chuyển hướng tay không thay được chuyển hướng tự động của nút người gọi không quản lý
    (409 `content.redirect_exists`).
  - Slug / địa chỉ / nguồn chuyển hướng vẫn duy nhất theo (khách, ngôn ngữ, loại) như trước, không theo website: không
    phá dữ liệu cũ, mỗi địa chỉ chỉ trỏ một mục nên tra công khai không mơ hồ. Hệ quả: hai website của cùng khách không
    dùng chung được một slug (vd cùng `/gioi-thieu`) — đặt slug khác hay dùng tiền tố; đổi sang duy nhất theo website
    là một việc riêng nếu chủ dự án cần.
  - Vì địa chỉ chung cả khách: đăng vào địa chỉ còn chuyển hướng (tự động hay tay) của nút người đăng không với tới
    (website khác) bị chặn 409 `content.path_reserved` — không xoá ngầm chuyển hướng của website khác, không lộ chi
    tiết chuyển hướng người đăng không xem được; chuyển hướng tay xem được thì vẫn 409 `content.path_has_redirect` như
    trước. Gỡ chặn: chọn slug khác hay nhờ người quản lý cả khách. Chiều ngược lại: mục đổi địa chỉ (đăng lại với slug mới,
    chuyển trang) mà ở địa chỉ CŨ có chuyển hướng tay của website khác thì 409 `content.old_path_reserved` — không ghi được 301 ở
    đó, nên người đọc của mục sẽ gặp 404; thà từ chối có lý do hơn mất người đọc lặng lẽ (gặp ngay ở quy trình chuyển website dưới
    đây). Gỡ / lưu trữ / xoá thì không chặn (404 thay cho 410). Khách có nhiều nút mà website không gửi `site` cũng bị chặn như vậy
    (module không biết website nào sẽ hỏi). Bỏ hẳn được chặn này khi nguồn chuyển hướng duy nhất theo website. Kiểm vòng / chuỗi chuyển hướng (`redirects_chain.rs`) cũng
    xét chuyển hướng của mọi website (cùng một không gian địa chỉ), nên chuyển hướng của nhánh khác có thể làm lệnh
    tạo chuyển hướng báo vòng / chuỗi dài. Xoá chuyên mục: còn chuyên mục con (kể cả của nút dưới mà người xoá không
    thấy) thì 409; xoá thì gỡ khỏi mọi bài, kể cả bài của nút dưới — chuyên mục là của nút người xoá quản lý.
  - Khoá vị trí hiển thị duy nhất theo (khách, nút, khoá): mỗi website có `home.hero` riêng. Endpoint quản trị gọi vị
    trí theo khoá kèm `?org_id=` (bỏ trống: vị trí của nút gốc — dùng chung, như trước C16; tool MCP có trường
    `org_id`).
  - Website nhận diện bằng tham số `site=<khoá>` trên mọi endpoint công khai (`resolve`, `entries`, `terms`, `authors`,
    `sitemap.xml`, `feed.xml`, `placements/{key}`), khoá tra trong cài đặt theo khách `content.sites` (JSON
    `{"<khoá>": {"org_id", "url"?, "name"?}}`, tối đa 20 website, khoá `a-z0-9-`). Chọn khoá trong cài đặt thay vì nhận
    thẳng id nút vì sitemap / feed cần địa chỉ tuyệt đối riêng của từng website (mỗi website một tên miền); thiếu `url`
    / `name` thì dùng `content.site_url` / `content.site_name`. Website thấy nội dung của nút mình, các nút trên và
    gốc (`scope::chain`, một truy vấn bảng closure của core), không thấy nhánh khác: bản đăng, chuyển hướng, chuyên mục /
    tác giả kèm bài, trang chuyên mục / tác giả, bản dịch (hreflang), sitemap (cả link tệp con mang `site`), feed. Vị
    trí: của nút website, không có thì của nút trên gần nhất (gốc cuối cùng), không bao giờ của nhánh khác. Khoá lạ hay
    nút đã mất: 404 `content.site_not_found`; khoá sai dạng: 400 `content.site_invalid` (không cache, không phản chiếu
    giá trị vào bản 404 được CDN giữ). Không gửi `site`: theo TÊN MIỀN của request (dưới đây), không thì cả khách như trước (website một-site
    không đổi gì; vị trí là của nút gốc).
  - Không gửi `site` mà request tới qua tên miền riêng gắn một nút (`RequestDomain` của core, gắn ở `PATCH /kernel/domains/{id}`): website là
    nút đó. Thứ tự: `site` gửi rõ → nút của tên miền → cả khách. Tên miền không gắn nút, hay gắn nút gốc: cả khách. Khách có khai nút này trong
    `content.sites` thì dùng địa chỉ và tên đã khai; chưa khai thì địa chỉ là `https://<tên miền>`. Nhiều website khai cùng nút: chọn cái có
    host của `url` khớp tên miền (rồi tới chỉ khác `www.`; không tính cổng, đường dẫn); không cái nào hay hơn một cái khớp thì địa chỉ là tên
    miền, không mượn tên của website khác. Giữ `site` vì website chạy ở máy chủ khác
    gọi API qua địa chỉ chung. Hệ quả khi nâng: tên miền ĐÃ gắn nút từ trước mà website không gửi `site` thì nay chỉ thấy nội dung của nút đó.
    Module khác hỏi qua `Content::site(&tenant, SiteChoice)`; `menus`, bình luận của `engage` theo cùng luật.
  - Cache: `site` nằm trong URL nên CDN / trình duyệt khoá cache theo website; ETag tính từ thân (khác nhau giữa
    website). Module không có bộ nhớ đệm công khai trong tiến trình.
  - Index công khai: m0013 thay index danh sách / sitemap của m0016 / m0017 bằng bản có `org_id` ở CUỐI (`… published_at,
    entry_id, org_id`): keyset vẫn đi trong index, `org_id IN (vài nút)` lọc ngay trên index.
  - **Chuyển mục sang nút khác** (`transfer.rs`, `POST /entries/{id}/transfer`, tool `transfer_entry`; không migration):
    - Đi cùng nhau trong một transaction: mục, mọi bản dịch, và (trang) mọi trang con kèm bản dịch của chúng, vì nhóm bản
      dịch và cây trang luôn thuộc một website. Không chọn "chặn khi còn bản dịch": gỡ khỏi nhóm rồi thì chưa có lệnh nối
      lại. Tối đa 200 mục một lần (409 `content.transfer_too_large`) để transaction ngắn. Trang còn trang cha ở lại: 409
      `content.transfer_has_parent`, người dùng đưa lên gốc trước — nhờ vậy chuyển nút KHÔNG BAO GIỜ đổi địa chỉ.
    - Quyền: `content.write` ở cả nút cũ và nút mới; có mục đang đăng thì thêm `content.publish` ở cả hai (nội dung rời một
      website và hiện ngay ở website kia). Nút không có, nút ngoài phạm vi, nút của khách khác: cùng một 403
      `org_out_of_scope`. `content.write_own` không đủ, như chuyển trang. Bản đang đăng mang nhãn `ai_generated` thì chỉ
      một người chuyển được (409 `content.ai_review_required`), vì đó là đưa nó lên một website mới. `If-Match` bắt buộc,
      là phiên bản của mục được gọi; các mục đi cùng cũng đổi phiên bản.
    - Chuyên mục / thẻ, tác giả: nút mới thấy được hết thì giữ nguyên; còn cái không thấy thì 409
      `content.transfer_links_not_visible` nêu id, người dùng gỡ trước. Không gỡ ngầm (mất phân loại mà không ai biết).
    - Lịch đăng / gỡ đang chờ: 409 `content.transfer_has_schedule`. Lịch chạy bằng quyền và phiên bản lúc hẹn nên chuyển
      xong sẽ hỏng; tự huỷ thì bài hẹn gỡ ở lại mãi. Lịch đã xong và yêu cầu duyệt đang chờ đi theo mục.
    - Địa chỉ: vẫn duy nhất trong cả khách nên không trùng mục khác ở website đích. Đụng chuyển hướng TAY mà website thấy
      mục sau khi chuyển đang dùng thì 409 `content.path_has_redirect` (không xem được: `content.path_reserved`), như khi
      đăng. Chuyển hướng tự động (địa chỉ cũ của mục) sang nút mới cùng mục, không thì người đăng ở nút mới không đăng lại
      được địa chỉ đó; không có event riêng cho từng chuyển hướng.
    - Website cũ (không thấy nút mới): địa chỉ thành 404, sitemap / feed / danh sách bỏ mục. Không tự ghi chuyển hướng
      sang website mới (module không biết chắc địa chỉ tuyệt đối của nó); biên tập viên đặt chuyển hướng tay ở website cũ
      được, cả trước khi chuyển — nó có tác dụng ngay khi mục rời đi. Hệ quả của luật "địa chỉ chung cả khách" ở trên:
      chuyển hướng tay đó còn thì TRANG (không phải bài viết) bị gỡ ở website mới không đăng lại được ở địa chỉ cũ (409
      `content.path_reserved`), cũng không đổi được địa chỉ (409 `content.old_path_reserved`) — nhờ người quản lý cả khách bỏ chuyển hướng, hay đổi slug. Bản CDN đang giữ hết hạn như mọi lần đổi nội dung;
      event `content.entry_transferred` (mỗi mục một event: nút cũ, nút mới, địa chỉ đã đăng) để xoá cache cả hai website.
      Menu của website cũ trỏ tới mục thì tự ẩn mục đó (M9).
    - `canonical_url` tuyệt đối ghi địa chỉ website cũ đi theo mục, không tự đổi (có thể là cố ý); sitemap của website mới
      coi là "trỏ nơi khác" nên bỏ mục tới khi biên tập viên sửa. Token xem trước đã phát vẫn mở được bản nháp tới khi hết
      hạn (mặc định 10 phút).
    - Khoá: luôn lấy khoá cây trang của khách trước, kể cả với bài viết — hai lệnh chuyển chạy lần lượt nên khoá nhiều
      dòng mục không kẹt nhau; thành viên của nhóm được đọc lại sau khi khoá, nên bản dịch đang tạo dở không bị bỏ lại.
  - Core đã gắn được tên miền riêng vào nút (`kernel_tenant_domains.org_id`) và cho module biết request tới qua
    tên miền nào (`RequestDomain::org`): website có tên miền riêng không phải gửi `site`.
- **Event nêu nút tổ chức:** mọi event của module mang `org_id` (nút của mục / chuyên mục / tác giả / chuyển hướng / vị trí) và khai
  `EventInfo::about_unit` — webhook, nhật ký và luật tự động giới hạn theo nhánh của core CHỈ nhận event qua trường này; thiếu thì
  webhook của nhánh im lặng, nhật ký ghi hết vào nút gốc. `content.entry_transferred` thuộc nút MỚI (`previous_org_id`: nút cũ);
  webhook của nhánh cũ không nhận nó — xoá cache ở cả hai website thì dùng webhook của cả khách.
- **Địa chỉ cho module khác:** `Content::site` trả kèm `SiteAddresses` của website được hỏi (hay của cả khách); `SiteAddresses::entry` / `term` ghép
  `href` của bài, trang, chuyên mục, thẻ theo tiền tố và ngôn ngữ của website đó, đúng địa chỉ `/public/resolve` nhận; `menus` dùng nó.
  `published_entries` không đọc thân bài (khách vãng lai gọi được qua menu, đếm bình luận).
- **Tách / gộp khách** (`relocation.rs`; việc người vận hành và cái gì đi ở mục "Tách / gộp khách"): mục, chuyển hướng, vị trí, tiền tố từng dùng, sổ
  lệnh ẩn đi theo nút; phần của mục (kể cả hai bảng nối) theo mục; chữ, SEO của chuyên mục theo chuyên mục; ba dòng khoá ở lại, khách mới tự tạo.
  - **Hồ sơ tác giả đã xoá theo yêu cầu không trở lại (28/12/2026):** hai đường xoá theo yêu cầu (của người trong hồ sơ, hay của tài khoản liên kết) ghi ID vào sổ `content_author_erased` (m0033); lượt gộp bỏ lại hồ sơ có trong sổ cùng dòng nối của nó, ảnh thì đóng sau đó. Sổ chỉ có ID ngẫu nhiên và lúc xoá,
    không giữ gì về người đó, nên giữ không hạn. Xoá tay (`DELETE /authors/{id}`) không phải yêu cầu của người trong hồ sơ nên không ghi; người đó đòi xoá sau khi hồ sơ đã bị xoá tay thì vẫn ghi ID nhận được, nên sổ có thể có ID của một liên hệ chưa từng là tác giả. Giới hạn: hồ sơ bị xoá tay TRƯỚC, rồi tài khoản liên kết mới bị xoá, thì bản chép ở nhánh vẫn sang khi gộp. Không ghi ID tài khoản để chặn: tách khách chép tài khoản với cùng ID nên người đó có thể còn làm việc ở nhánh, chặn là mất hồ sơ của họ; người đó đòi xoá thì xử lý hồ sơ ở cả hai khách. Khách bị gộp mang sổ của mình theo; khách nhận đang giữ hồ sơ có trong sổ đó thì không tự xoá (bài của họ đang dùng), bản chạy thử nhắc.
    Ảnh của hồ sơ bị bỏ lại được đóng đích danh như lúc chính người đó đòi xoá: bài khác còn đặt ảnh ấy, hay người khác tải nó lên, thì cũng thôi mở được. Ảnh thừa của hồ sơ hai bên cùng có thì chỉ đóng khi không nơi nào khác dùng.
    Mỗi khách trả lời yêu cầu gửi tới mình: xoá ở khách cũ không xoá bản chép ở khách đã tách ra.
  - **Chuyên mục, thẻ hai khách cùng giữ (28/12/2026):** gộp giữ trọn bản của khách nhận (`relocation_check.rs`), không ghép chữ hai bên: ghép thì trang của khách nhận có thêm ngôn ngữ và SEO mà không ai ở đó duyệt. Bản chạy thử báo số dòng không sang.
  - **Hai nhánh cùng gốc gộp vào một khách thứ ba (28/12/2026):** nhánh sang sau dùng lại bản nhánh trước đem tới (cùng ID), nên bản đó được đưa lên nút chung gần nhất. Chọn vậy thay vì từ chối: từ chối thì người vận hành phải gộp cả hai về khách cũ trước, mà khách cũ có thể không còn.
    Không có event cho từng dòng: `kernel.relocation_finished` đã bảo nơi giữ bản sao đọc lại cả khách.
  - **Trần 5 cấp:** gộp làm cây sâu quá trần thì từ chối trước khi chép gì; để qua thì trang của chuyên mục trên cùng thiếu bài ở cấp sáu mà không ai được báo.
  - Địa chỉ cũ do máy ghi khi đổi địa chỉ chuyên mục ở nút trên được chép theo chuyên mục. Chuyển hướng người ta tự lập ở nút trên thì ở lại.
  - Khách nhận đã xoá hẳn một chuyên mục (địa chỉ cũ trả 410) mà khách kia còn thì chuyên mục trở lại cùng bài dùng nó, ở địa chỉ hiện tại; địa chỉ cũ vẫn 410.
- **Dời nút trong cây tổ chức (`moved_units.rs`, 28/12/2026):** bài của nút dời đi thôi hiện chuyên mục, tác giả ở nhánh cũ (website chỉ thấy thứ ở nút của nó và nút trên). Dòng nối được GIỮ, dời về thì hiện lại. Không tự đưa chuyên mục lên nút chung: người quản lý nhánh cũ sẽ mất quyền sửa thứ của mình.
  - Người giữ `content.publish` ở nút có bài bị vậy nhận MỘT tin `content.links_lost` (xếp 10 phút, để dời nhầm rồi dời về thì không ai nhận gì), mở danh sách `GET /entries?lost_links=true&org_id=<nút>` (tool đọc danh sách mục cùng tham số). Bộ lọc này bắt buộc có `org_id` và gồm cả nút dưới, khác `org_id` đứng một mình.
    Các nút thấy cùng một bộ chuyên mục, tác giả được hỏi chung một câu; một lượt nêu tối đa 100 nhóm như vậy trong phạm vi người gọi đọc được, sửa xong thì các nhóm sau hiện ra. Khách chỉ đặt chuyên mục, tác giả ở nút gốc thì không tốn câu nào trên bài.
  - Tin KHÔNG nói về chuyên mục có cha ở nhánh cũ: trang của nó vẫn mở, chỉ không nằm dưới cha.
  - Tách một nút đã dời như vậy: thứ của nhánh cũ ở lại, nên khách mới bỏ các dòng nối không còn trỏ đâu (bản chạy thử báo số lượng) và đưa chuyên mục mất cha lên cấp một (khi event báo tách xong, hay khi module được bật lại nếu lúc tách nó đang tắt). Vì thế gộp về không gắn lại chúng.
  - Sổ lệnh ẩn theo nút chứ không theo mục: nó phải còn đủ hạn luật định cả khi mục đã xoá. Bài đang bị ẩn vẫn 451 ở khách mới.
  - Khoá chính (khách, id) ở chuyên mục, chữ, SEO của nó và tác giả (m0031): bản chép giữ nguyên `id`, nên hai nhánh dùng chung một chuyên mục tách được vào cùng một
    database.
  - Job lịch do core chuyển. Bản chụp quyền của người hẹn đổi sang khách mới lúc lịch CHẠY (`asked_here`), không chờ event báo tách xong: job có thể chạy
    trước event. Quyền vẫn cắt theo quyền họ có ở khách đó lúc ấy; không có tài khoản hay quyền thì lịch `failed` kèm mã, bài không lên.
- **Trang chuyên mục cha gồm cả cây con (chủ dự án, 23/12/2026):** `GET /public/terms/category/{slug}`, `GET /public/entries?term=`
  và feed lọc theo chuyên mục trả bài đang đăng của chính chuyên mục và mọi chuyên mục dưới nó, mỗi bài một lần, keyset theo ngày
  đăng như trước. Trang tồn tại khi cây con có ít nhất một bài website thấy được (đúng ngôn ngữ, đúng nút, không bị ẩn); không có
  thì 404. Thẻ không có cây; danh sách quản trị không đổi.
  - Một luật cho cả menu và trang (`terms_read.rs`: `live_posts`, `carries_live_post`, cây theo `parent_id` tối đa 5 cấp): chuyên
    mục con menu tự liệt kê ⇔ trang của nó 200. Chuyên mục con thiếu tên ở ngôn ngữ đang hỏi vẫn góp bài cho cha. Mục menu trỏ
    THẲNG một chuyên mục trống vẫn hiện (người sửa menu tự chọn), trang 404 như cũ.
  - Số truy vấn cố định: đi cây mỗi cấp một câu (4 câu, kể cả cấp rỗng hay slug không có, để chuyên mục chỉ có nháp không khác
    slug không có). Cây con tối đa 10.000 chuyên mục (gần gốc trước, quá thì ghi log cảnh báo).
  - Câu danh sách: một term thì `EXISTS` như trước; cả cây con thì `entry_id IN (SELECT …)` — với `EXISTS`, SQLite dò từng
    chuyên mục cho từng bài duyệt qua (đo: 50.000 bài, 500 chuyên mục con, bài hiếm: 6,6 giây; `IN`: vài chục ms). PostgreSQL
    cùng dữ liệu khoảng 100 ms ở trường hợp xấu nhất (duyệt hết index ngày đăng). Đi theo index có sẵn, không migration.
    Đánh đổi: mỗi trang của chuyên mục có con đọc mọi dòng nối của cây một lần (tăng tuyến tính theo số bài trong cây).
- **Module khác chỉ nhận thứ website hiện được** (`content::api::Content`, chốt 22/12/2026): `published_entries`, `terms` và chuyên mục con
  chỉ trả ngôn ngữ khách đang bật, như endpoint công khai — tắt một ngôn ngữ là menu (sau thời gian nhớ đệm) và bình luận không còn bài của nó. Chuyên mục con: xem
  "Đọc chuyên mục con cho module khác".
- **Ngôn ngữ của chuyên mục / thẻ:** thêm chữ ở ngôn ngữ khách chưa bật thì 400 `content.locale_not_allowed`, như bài viết. Ngôn ngữ
  term đã có thì vẫn nhận sau khi bị tắt (sửa, gửi lại nguyên văn, bỏ), như bài viết đã có: giao diện gửi lại cả danh sách không bị hỏng.
- Vị trí hiển thị và banner (`placements`, `banners`, việc C19) thuộc module `content`, không tách module riêng (chủ dự án, 21/12/2026): giữ một nơi cho mọi nội dung biên tập của website ngay từ đầu.
- Vị trí hiển thị (`content_placement`, m0014, `placements.rs`, `placements_http.rs`): khoá ổn định theo khách và nút
  tổ chức từ C16 (`home.hero`: chữ thường ASCII, số, nối bằng một `.` / `-` / `_`, tối đa 64), không đổi sau khi tạo (website đã gọi
  theo nó); tên chỉ cho người quản trị. Vị trí dùng chung mọi ngôn ngữ (bố cục website không đổi theo ngôn ngữ), ngôn
  ngữ nằm ở banner. Chỉ giữ khoá + tên (đặc tả cũ còn kiểu hiển thị, tỉ lệ ảnh, thiết bị, loại trang, bộ vị trí chuẩn:
  để sau khi website cần). Permission riêng `content.placements.manage` cho mọi lần ghi vị trí / banner (người làm
  marketing đổi banner mà không sửa được bài); đọc phía quản trị cần `content.read` như chuyển hướng. Xoá vị trí còn
  banner: 409 `content.placement_in_use`. Sửa / xoá bắt buộc `If-Match`.
- Banner (`content_banner`, `banners.rs`, `banners_http.rs`): tiêu đề (bắt buộc, cũng là chữ thay ảnh), chữ phụ,
  link, ảnh, ngôn ngữ, thứ tự, `starts_at` / `ends_at` (UTC, lưu tới giây; `ends_at` không tính, phải sau
  `starts_at`), bật / tắt. Chữ chặn ký tự điều khiển / vô hình như SEO; link dùng đúng
  `redirects_check::check_target`; ảnh kiểm và gắn như ảnh SEO (khoá liên kết riêng `content.banner:<id>`, đối chiếu
  gỡ ảnh không dùng ngay sau mỗi lần sửa / xoá, và chạy lại khi nhận event `content.banner_updated` / `_deleted` của
  chính module — event được gửi lại khi handler lỗi, nên `files` lỗi thoáng qua không để liên kết thừa ở lại). Khe hẹp
  như SEO: lần đối chiếu của lệnh trước đọc dòng banner đúng trước khi lệnh sau (dù `If-Match` đúng) ghi ảnh mới, rồi
  gỡ đúng sau lần gắn lại của lệnh sau — ảnh vẫn hiện, chỉ mất "được banner giữ" khi người tải lên bị xoá tài khoản. Sửa banner là `PUT` thay cả nội dung (không cần phân biệt "bỏ trống"
  với "xoá" từng trường). Tối đa 100 banner mỗi vị trí (mọi ngôn ngữ, `content.placement_full`): giữ endpoint công
  khai và lần sắp lại nhỏ. Không giữ ID người tạo (không thêm dữ liệu cá nhân; event có `Actor`).
- Ảnh màn nhỏ của banner (m0027, `mobile_image_file_id`): tuỳ chọn, chỉ đi kèm ảnh chính (gửi một mình: 422 `needs_image`); kiểm, gắn, gỡ,
  nhãn AI như ảnh chính, cùng khoá liên kết. Endpoint công khai trả `mobile_image_url` đã rơi về ảnh chính khi không có ảnh riêng hay ảnh
  riêng chưa công khai, nên website dùng thẳng nó cho màn nhỏ; `mobile_image_file_id` vẫn cho biết có ảnh riêng không. Không thêm truy vấn.
- Thứ tự banner: `position` trong (vị trí, ngôn ngữ); banner mới / đổi ngôn ngữ xếp cuối. Sắp lại cả một ngôn ngữ một
  lần (`PUT …/placements/{key}/order`, đủ danh sách, sai lệch 409 `content.banner_order_mismatch`) với `If-Match` của
  VỊ TRÍ: sắp lại đổi phiên bản vị trí (không đổi phiên bản banner), nên hai người sắp lại cùng lúc thì người sau 412
  (cả khi sắp hai ngôn ngữ khác nhau, hay một người đổi tên vị trí: một phiên bản cho cả vị trí, đơn giản hơn phiên bản
  theo ngôn ngữ; người nhận 412 đọc lại rồi gửi lại). Tối đa 100 id mỗi lần (422).
  Banner mang nhãn AI (`content_banner.ai_label`, m0023) theo đúng luật của hồ sơ tác giả / chuyên mục (hiện ngay, không có bản
  nháp; căn cứ ở mục nhãn AI): agent hay lệnh qua MCP đổi chữ, link, ảnh, ngôn ngữ thì `ai_generated`; chỉ đổi khung giờ, bật /
  tắt, thứ tự thì không; hạ cần một người có `content.publish`. Endpoint công khai trả `ai` cho từng banner. Banner cũ: `none`.
  Mọi lần ghi banner khoá dòng vị trí trước rồi mới tới dòng banner (một thứ tự khoá, không kẹt trên PostgreSQL); nhờ
  vậy đếm giới hạn, tính thứ tự cuối và xoá vị trí không tranh nhau.
- Endpoint công khai `GET /public/placements/{key}?locale=` (`banners_public.rs`): khách như C12a; ngôn ngữ đúng dạng
  và đang bật như C12a; chỉ banner đã bật, trong khung giờ lúc gọi, đúng ngôn ngữ (không rơi về ngôn ngữ khác), theo
  thứ tự; chỉ id, tiêu đề, chữ phụ, link, ID và địa chỉ ảnh (C13b). Vị trí không có (hay khoá sai dạng):
  404 `content.public_placement_not_found`, cache ngắn như C12a; vị trí không có banner nào đang hiện: 200 danh sách
  rỗng. Hai câu SQL dù bao nhiêu banner (test đo).
- Cache theo khung giờ: tính mốc đổi kế tiếp (banner chưa tới giờ bắt đầu, banner đang hiện sắp hết giờ). Không có mốc
  thì `PublicCache::revalidate` như C12a; có mốc thì `PublicCache::revalidate_for` với số giây nguyên tới mốc làm tròn
  XUỐNG rồi trừ một giây (CDN đếm từ lúc nhận câu trả lời). Core lấy số nhỏ hơn giữa nó và
  `AUTOXIDE_HTTP_PUBLIC_CACHE_SECONDS`, không cho `stale-while-revalidate` qua mốc, trình duyệt luôn hỏi lại, và 0 vẫn là
  tắt. Đổi bật / tắt hay sửa banner (không theo giờ) hiện sau tối đa một thời hạn cache như C12a.
- Một mục (`content_entry`) là một bài viết (`post`) hay trang (`page`) trong một ngôn ngữ; slug duy nhất theo (khách,
  loại, ngôn ngữ), làm từ tiêu đề bỏ dấu khi không gửi; slug tự sinh trùng thì thêm `-2`, `-3`… (thử từng lô 20 ứng viên,
  tranh nhau thì thử lại), slug do người dùng đặt trùng thì 409 `content.slug_taken`.
- Ngôn ngữ cho phép và mặc định: biến `APP_CONTENT_LOCALES` (mặc định `vi,en`) và `APP_CONTENT_DEFAULT_LOCALE` (`vi`)
  là giá trị chung; mỗi khách đặt riêng bằng cài đặt theo khách của core `content.locales`, `content.default_locale`
  (khách không đặt thì dùng giá trị chung; mặc định không nằm trong danh sách thì lấy ngôn ngữ đầu danh sách).
- Sửa và xoá bắt buộc `If-Match` (thiếu: 428): hai biên tập viên hay agent không ghi đè nhau.
- Xoá tài khoản: bài viết thuộc website nên ở lại, chỉ bỏ dấu người tạo (`created_by` thành `NULL`) — giữ đúng nghĩa
  xoá dữ liệu cá nhân mà không mất nội dung của website.
- Xem trước bản nháp (`preview.rs`): token không lưu bảng, ký HMAC-SHA256 bằng `APP_CONTENT_PREVIEW_SECRET` (secret
  riêng của tính năng, ít nhất 32 ký tự; không đặt thì tắt, 503 `content.preview_disabled`; đổi secret là thu hồi mọi
  link) chứ không bằng `SecretKey` của core: người vận hành tắt / thu hồi riêng được tính năng này, và core chưa có hàm
  ký / kiểm ổn định cho module nên dùng thẳng `hmac` + `sha2` (cùng bản core dùng, không thêm crate vào bản dựng). Phần
  được ký: nhãn mục đích, ID khách, ID mục, hạn (mặc định 600 giây, `APP_CONTENT_PREVIEW_TTL_SECONDS` 60–86400). Xin
  token cần `content.write` (như đặc tả cũ: quyền sửa bài). Token chỉ mở được ở khách của request (tên miền / header);
  khác đặc tả cũ, không mở khách ghi trong token khi request không nêu khách — tránh đọc chéo khách. Token sai, hết
  hạn, khách khác, bài đã xoá: cùng 404 `content.preview_token_invalid`. Hai route `no_store` và
  `no_index` (`X-Robots-Tag: noindex`), kể cả trên lỗi; riêng lỗi query sai dạng (thiếu `token`) thì không có hai header
  này, thân lỗi đó không chứa gì của bản nháp. Đọc mục bằng `read_latest` để xoá bài là thu hồi ngay.
  Token nằm ở query (theo đặc tả): core không log query, nhưng proxy / CDN phía trước nên bỏ query của
  `/api/v1/content/public/preview` khỏi log; mỗi môi trường (staging, production) một secret khác nhau.
- Nhãn nội dung do AI tạo, quyền `_own`, gửi duyệt (C15; `ai_label.rs`, `review.rs`) — căn cứ (do AI rà 21/12/2026):
  - **Luật Trí tuệ nhân tạo số 134/2025/QH15** (Quốc hội thông qua 10/12/2025, hiệu lực 01/3/2026). Điều 3 khoản 4–6:
    "nhà cung cấp" đưa hệ thống AI ra thị trường; "bên triển khai" dùng hệ thống AI trong hoạt động nghề nghiệp,
    thương mại, dịch vụ (người vận hành website dùng agent viết bài là bên triển khai). Điều 11 khoản 3: bên triển khai
    thông báo rõ khi đưa ra công cộng văn bản, âm thanh, hình ảnh, video do AI tạo / chỉnh sửa nếu có khả năng gây nhầm
    lẫn về tính xác thực của sự kiện, nhân vật; khoản 4: âm thanh, hình ảnh, video mô phỏng ngoại hình, giọng nói người
    thật hay tái hiện sự kiện thực tế phải gắn nhãn dễ nhận biết; khoản 5: duy trì thông tin minh bạch suốt thời gian
    cung cấp nội dung; khoản 2: đánh dấu máy đọc là nghĩa vụ của nhà cung cấp hệ thống AI. Điều 33 bãi bỏ Chương IV
    Luật Công nghiệp công nghệ số 71/2025/QH15 (Điều 44–45 "dấu hiệu nhận dạng" sản phẩm AI, hiệu lực 01/01/2026 — chỉ
    áp dụng tới 28/02/2026). Điều 35: hệ thống AI đã chạy trước 01/3/2026 có 12 tháng (18 tháng với y tế, giáo dục,
    tài chính) để tuân thủ.
  - **Nghị định 142/2026/NĐ-CP** (ký 30/4/2026, hiệu lực 01/5/2026; Công báo số 278 ngày 18/5/2026). Điều 17: đánh
    dấu kỹ thuật máy đọc chỉ bắt buộc với âm thanh, hình ảnh, video, không bắt buộc với văn bản; là việc của nhà cung
    cấp hệ thống AI. Điều 18: khoản 1 thông báo như Luật Điều 11 khoản 3 (thêm "nguồn gốc nội dung"); khoản 2 nhãn với
    âm thanh / hình ảnh / video mô phỏng người thật hay tái hiện sự kiện; khoản 3 thông báo phải rõ ràng, có trước hoặc
    tại lúc người đọc tiếp cận, không che giấu, hợp loại nội dung, không cản trở đáng kể việc xem; khoản 4 miễn nhãn cho
    văn bản chỉ được sửa chính tả, ngữ pháp, tóm tắt, diễn giải, dịch mà không sai lệch nội dung gốc, nội dung nội bộ,
    nội dung thử nghiệm không công khai; khoản 5 hình thức tuỳ chọn: trên nội dung, ở tiêu đề / mô tả / chú thích, trên
    giao diện nền tảng; khoản 7 Bộ Khoa học và Công nghệ công bố hướng dẫn kỹ thuật tham chiếu (chưa thấy bản nào lúc rà).
  - Nguồn đã đọc: toàn văn Nghị định 142/2026/NĐ-CP trong Công báo số 278 (congbaocdn.chinhphu.vn, bản PDF có chữ ký
    số); toàn văn Luật 134/2025/QH15 (bản Word trên luatvietnam.vn, đối chiếu bản trên hethongphapluat.com — chưa lấy
    được bản Công báo); tin luatvietnam.vn / lsvn.vn về Điều 44 Luật 71/2025/QH15. Không thấy văn bản sửa đổi Nghị
    định 142 hay hướng dẫn của Bộ Khoa học và Công nghệ tới ngày rà.
  - Cách làm và chỗ chọn an toàn hơn: (1) Nhãn của mục: `none`, `ai_assisted` (AI hỗ trợ — thường thuộc trường hợp miễn
    của Điều 18 khoản 4 điểm b), `ai_generated` (AI tạo phần lớn). Luật chỉ bắt thông báo khi nội dung "có khả năng
    gây nhầm lẫn"; module không tự đánh giá được, nên MỌI mục `ai_generated` đều báo website phải thông báo
    (`ai.notice_required`). Luật chọn nhãn nào phải thông báo là dữ liệu có ngày hiệu lực (`NOTICE_RULES` trong
    `ai_label.rs`): luật đổi thì thêm dòng mới. (2) Bên gọi không phải người (`ActorKind` khác `Human` / `Support`:
    agent qua API key hay OAuth, tài khoản dịch vụ, app) hay gọi qua tool MCP (client MCP là AI dù dùng API key loại
    người): mục tạo mang `ai_generated`; sửa tiêu đề / slug / tóm tắt / thân bài / SEO nâng nhãn lên `ai_generated`;
    bản dịch giữ ít nhất nhãn của mục gốc. (3) Nhãn chỉ một NGƯỜI có `content.publish` hạ được (agent không bao giờ),
    mỗi lần đổi có event `content.entry_ai_label_changed` (lưu vết cho kiểm tra, Nghị định 142 Điều 16 khoản 2 điểm c).
    (4) Luật không bắt người duyệt trước khi đăng, nhưng việc đánh giá "có gây nhầm lẫn" và nhãn ảnh / video mô phỏng
    người thật là trách nhiệm của bên triển khai, cần người chịu trách nhiệm: mục `ai_generated` chỉ một người đăng
    được (agent có `content.publish` cũng nhận 409 `content.ai_review_required`), agent gửi duyệt
    (`request-review`); người đăng là người duyệt, bản đã đăng mang `ai_reviewed`. Mục `ai_assisted` agent có
    `content.publish` đăng được. (5) Nhãn đi cùng bản đã đăng (`content_published`) và chỉ đổi khi đăng lại, nên được
    duy trì suốt thời gian đăng (Luật Điều 11 khoản 5).
  - `content.write_own` / `content.delete_own` cho agent: chỉ mục do CHÍNH bên gọi tạo — cùng tài khoản, cùng khoá API
    (hay cùng không có), cùng loại bên gọi; mục tạo trước m0012 không ai "sở hữu" theo nghĩa này. Các client OAuth và
    phiên MCP đăng nhập của cùng một tài khoản đều không có khoá nên "sở hữu" mục của nhau (vẫn trong một tài khoản).
    `write_own`: tạo nháp (không đặt dưới trang cha — cần `content.write`), sửa tiêu đề / slug / tóm tắt / thân bài,
    đặt (nâng) nhãn, gửi / rút duyệt; việc khác (SEO, chuyên mục, tác giả, bản dịch, phiên bản, chuyển trang) vẫn cần
    `content.write`. Chỉ một NGƯỜI có `content.publish` từ chối được yêu cầu duyệt, và chỉ người đăng mới làm yêu cầu
    xong. `delete_own`: chỉ mục không đang đăng (gỡ bài khỏi website
    cần `content.publish`); không đánh dấu `Destructive` vì chỉ xoá nháp của chính mình và API key không xác nhận lại được.
    Kiểm ở service (REST và MCP cùng đường); sai: 403 `permission_denied`.
  - `content.publish_own` (`publish_own.rs`): người viết tự đăng, gỡ, lưu trữ, khôi phục và đặt / huỷ lịch cho mục do chính
    mình tạo, không cần `content.publish`. Mọi rào khác của việc đăng giữ nguyên (phạm vi website, `If-Match`, ẩn vì pháp lý,
    ảnh công khai, kiểm lại quyền lúc lịch chạy).
    - **Ai là người tạo:** cùng nghĩa với hai quyền `_own` trên, ghi lúc tạo dòng mục và không bao giờ đổi. Bản dịch thuộc
      người TẠO bản dịch, không thuộc người viết bản gốc. Chuyển mục sang website khác không đổi người tạo, nhưng họ cần
      quyền ở website mới. Module không có lệnh nhân bản: chép tay thành bài mới thì người tạo bài mới là chủ; khôi phục phiên
      bản cũ, hay người khác sửa hộ, không đổi chủ. Không có lệnh chuyển tay cho người khác: cần thì người có
      `content.publish` đăng thay. Mục tạo qua khoá API hay MCP không thuộc người đó khi họ đăng nhập, và ngược lại. Tài
      khoản bị xoá, mục tạo trước m0012: không còn ai là chủ.
    - **Nhãn AI:** mục `ai_generated` vẫn cần một NGƯỜI có `content.publish` (người viết không tự duyệt bài mình: đăng thì
      409 `content.ai_review_required`, hẹn lịch đăng bị từ chối ngay). Mục `ai_assisted` tự đăng được nhưng `reviewed` là
      `false`, yêu cầu duyệt đang chờ vẫn chờ.
    - **Không động tới bài của người khác:** đăng lại trang với slug mới mà trang con đang đăng phải đổi địa chỉ thì 403
      `content.publish_own_moves_subpages`. Đăng trang vào địa chỉ của một bài viết đang đăng (website đặt bài ở gốc, trang thắng) thì 403
      `content.publish_own_hides_post`, xét bài của mọi website trong khách. Đăng vào địa chỉ CŨ của bài người khác (chỉ còn chuyển hướng tự động ở đó)
      thì được, và chuyển hướng ở địa chỉ đó mất: link cũ của bài kia mở ra bài mới. Đổi chuyên mục / thẻ / tác giả của bài đang đăng, chuyển trang hay website của bài
      đang đăng, gỡ ẩn kèm đăng, hạ nhãn AI vẫn cần `content.publish`.
    - Biên tập viên gỡ bài thì tác giả có quyền này đăng lại được: muốn chặn thì rút quyền, hay ẩn bài nếu là lý do pháp lý.
      Tác giả cũng huỷ được lịch người khác hẹn trên bài của mình.
  - Nghĩa vụ của người vận hành website (chủ dự án cần biết, ghi vào hướng dẫn cho khách): website phải hiện thông báo
    "nội dung do AI tạo" khi `ai.notice_required` là `true` — rõ ràng, trước hoặc tại chỗ người đọc thấy nội dung (trên
    bài, ở tiêu đề / mô tả / chú thích, hay trên giao diện trang), cả trong danh sách bài; ảnh / video do AI tạo mô phỏng
    người thật hay tái hiện sự kiện thật phải có nhãn riêng — module mới gắn nhãn theo mục, chưa theo từng ảnh: biên
    tập viên đặt nhãn `ai_generated` cho mục và ghi chú thích ảnh. Hệ thống AI đã chạy trước 01/3/2026 phải tuân thủ
    trước 01/3/2027.
  - Còn hở (ghi để làm sau): lịch đăng do agent hẹn cho mục `ai_generated` được nhận rồi mới hỏng lúc chạy
    (`content.ai_review_required` trong `error_code`); lệnh agent được người duyệt qua lớp duyệt của core vẫn tính là
    agent (core chưa có hàm ổn định cho biết lệnh đã được duyệt); tài khoản dịch vụ, app, SCIM cũng bị coi như agent
    (gắn nhãn `ai_generated`) — chọn thừa hơn thiếu; một người có `content.manage` xoá thứ mang nhãn (hồ sơ, một ngôn
    ngữ của chuyên mục, bài) rồi tạo lại bằng đúng chữ đó thì chữ mới không có nhãn: module không biết nguồn gốc chữ một
    người gửi lên.
  - **Hồ sơ tác giả và chữ của chuyên mục / thẻ cũng mang nhãn AI** (m0021, `ai_label::live_label`; do AI áp dụng
    22/12/2026 theo đúng căn cứ đã rà ở trên: Luật 134/2025/QH15 Điều 11 khoản 3 và 5, Nghị định 142/2026/NĐ-CP Điều 18
    khoản 1, 3, 5 — không rà thêm văn bản mới). Hai thứ này hiện NGAY trên website, không có bản nháp, nên:
    - Nhãn nằm trên chính dòng: `content_author.ai_label`; với chuyên mục / thẻ là `content_term_text.ai_label`, mỗi ngôn
      ngữ một nhãn (như bài viết mỗi ngôn ngữ một mục) — agent dịch thêm tiếng Anh không làm bản tiếng Việt của người viết
      bị gắn nhãn. Dòng có trước m0021: `none`.
    - Cùng luật với bài: bên gọi không phải người, hay gọi qua MCP, mà ghi nội dung người đọc thấy (tên, slug, giới thiệu,
      ảnh; tên / slug / mô tả của ngôn ngữ gửi lên) thì nhãn thành `ai_generated`; chỉ đổi tài khoản liên kết hay vị trí
      trong cây thì không. Nâng: ai sửa được là được. Hạ: một NGƯỜI có `content.publish` ở nút của dòng, không thì 403
      `content.ai_label_locked`. Người sửa chữ mà không nêu nhãn thì nhãn giữ nguyên.
    - Đặt nhãn bằng trường `ai_label` của lệnh tạo / sửa sẵn có (không thêm endpoint riêng như bài): chữ và nhãn đổi cùng
      một lần, cùng `If-Match`. Tool MCP không có trường này (ghi qua MCP luôn là `ai_generated`). Event
      `content.author_*`, `content.term_*` mang nhãn trước / sau, để lưu vết việc hạ nhãn.
    - Endpoint công khai trả `ai` cùng dạng với bài ở mọi chỗ có hồ sơ tác giả (kèm bài, danh sách, trang tác giả) và ở
      trang chuyên mục / thẻ; `reviewed` luôn `false` vì không có bước duyệt. KHÔNG chặn agent có `content.manage` ghi
      thẳng: luật đòi thông báo chứ không đòi duyệt, và thông báo đi cùng ngay. Nghĩa vụ của website như với bài: hiện
      thông báo ở nơi hiện giới thiệu, ảnh tác giả hay mô tả chuyên mục khi `ai.notice_required` là `true`.
    - Tên chuyên mục / thẻ đứng một mình (nhãn trên bài, menu, feed) và tên tác giả trong feed không kèm nhãn: vài chữ phân
      loại, không có khả năng gây nhầm lẫn về sự kiện hay nhân vật (điều kiện của Điều 11 khoản 3).
    - Bản xuất dữ liệu cá nhân của tác giả có thêm nhãn.
  - Nhãn AI ngoài endpoint JSON (do AI rà 21/12/2026, cùng căn cứ trên): xem trước bản nháp (`/public/preview`) trả
    `ai` cùng dạng endpoint công khai (`reviewed` luôn `false`: người duyệt bằng cách đăng), để trang xem trước hiện đúng
    thông báo sẽ có. Feed Atom (`feed.rs`) được trình đọc feed hiển thị NGOÀI website, nên module tự đặt thông báo vào
    feed theo ba lớp: (1) `<category scheme="urn:autoxide:content:ai-label" term="<nhãn>" label="<chữ thông báo>">` —
    phần tử chuẩn RFC 4287 mục 4.2.2, trình đọc nào cũng giữ, nhiều trình đọc hiện `label`; `scheme` riêng để không lẫn
    với chuyên mục / thẻ; (2) phần tử mở rộng `<ai:disclosure label reviewed notice_required>` ở namespace riêng
    `urn:autoxide:content:ai` (RFC 4287 mục 6.4 "structured extension": trình đọc không hiểu thì bỏ qua, không làm hỏng
    feed) cho máy đọc, cùng ý nghĩa với `ai` của endpoint công khai; (3) khi phải thông báo, `<summary>` mở đầu bằng chữ
    thông báo (có `<summary>` cả khi bài không có tóm tắt) — trình đọc nào cũng hiện tóm tắt, đáp ứng "rõ ràng, trước
    hoặc tại lúc tiếp cận" và "ở tiêu đề / mô tả / chú thích" của Nghị định 142/2026 Điều 18 khoản 3, 5. Không sửa
    tiêu đề (giữ tiêu đề người viết đặt, tránh lặp chữ khi website đã tự hiện nhãn). Chữ thông báo cố định trong code
    (`ai_label::notice_text`: tiếng Việt khi ngôn ngữ chính `vi`, còn lại tiếng Anh), không lấy từ dữ liệu người dùng;
    vẫn đi qua bộ thoát XML như mọi chữ.
- Tìm kiếm bài (C18, `search.rs`, m0019, m0032): `q` trên `GET /entries`, `GET /public/entries` và tool `list_entries`, bằng bộ tìm của core
  (`autoxide_kernel::search::TextSearch`) như `catalog`: mỗi từ gõ phải là ĐẦU một từ trong tiêu đề hay tóm tắt, thứ tự bất kỳ, không phân biệt hoa
  thường, dấu và dấu câu. Trước m0032 là chứa chuỗi bất kỳ; đổi vì cách đó không dùng được chỉ mục và ô tìm chung phải khớp như ô tìm của module.
  - Cột `search_folded` giữ khoá từ (`word_key`), ghi cùng câu `INSERT` / `UPDATE` mỗi lần ghi tiêu đề / tóm tắt; bản đã đăng
    (`content_published`) chép cột lúc đăng, nên tìm công khai chỉ thấy chữ ĐÃ ĐĂNG. Hai cột đều có chỉ mục. Từ một chữ cái thì chỉ mục không giúp: câu đi theo index của danh sách.
  - `q` tối đa 100 ký tự (422 trường `q`); chỉ tính 8 từ đầu; trống / chỉ khoảng trắng / chỉ dấu rời: không lọc; chỉ có dấu câu: không khớp gì. Giữ keyset, thứ tự và mọi
    bộ lọc hiện có. Danh sách công khai không cho đếm kèm `q`.
  - Không tìm thân bài: thân tới 512 KiB mỗi mục, chỉ mục của nó lớn gấp nhiều lần dữ liệu. Tiêu đề + tóm tắt đủ cho ô tìm của trang quản trị và website lúc này.
- **Tìm kiếm chung** (`find.rs`, 24/12/2026; `FinderSource` của core): bốn loại `content.post`, `content.page`, `content.category`, `content.tag`, nên gõ `is:page` là
  chỉ tìm trang. Quyền `content.read`, trong các đơn vị người gọi đọc được và đang chọn: cùng tập với `GET /entries`, `GET /terms`, gồm bản nháp của người khác
  và bài đang bị ẩn vì lý do pháp lý (danh sách cũng trả chúng). Chuyên mục, thẻ tìm theo tên ở mọi ngôn ngữ (`content_term_text.search_folded`, m0032), mỗi cái một dòng.
  Dòng phụ là ngôn ngữ và địa chỉ. Chưa nêu màn hình (`screen` rỗng): module chưa khai mục điều hướng; giao diện mở theo loại và ID.
- **Số liệu tổng quan** (`figures.rs`, 24/12/2026; `FigureSource` của core), theo `content.read`: `content.reviews_waiting` đúng bằng số dòng của `GET /reviews`;
  `content.schedules_failed` đếm lịch hỏng trong 7 ngày (index `content_schedule_finished_idx`). Lịch hỏng không bao giờ đổi trạng thái, đếm hết thì con số chỉ tăng.
- **Ẩn vì lý do pháp lý — 451** (m0024, `restrictions.rs`, `api/takedown_law.rs`, `restrictions_http.rs`; do phiên điều phối giao, 22/12/2026):
  - **Lớp phủ, không phải trạng thái đăng mới.** Bản đã đăng nằm nguyên với cờ `restricted` (chép trên `content_entry`, `content_published`), sổ
    ở `content_restriction`. Vì vậy địa chỉ vẫn giữ chỗ, trang con của trang bị ẩn vẫn chạy (gỡ thường thì bị luật "cha đã đăng" chặn), và gỡ
    ẩn là hiện lại đúng bản cũ. Một mục mang được nhiều lệnh ẩn: gỡ hết mới hiện. Mọi truy vấn công khai trên bản đã đăng phải thêm
    `restrictions::shown()`; cờ nằm cuối index `content_published_shown_idx` để sitemap, trang chuyên mục / thẻ, trang tác giả vẫn chỉ đi trong index.
  - **Người đọc:** 451 `content.public_restricted` ở địa chỉ hiện tại, ở địa chỉ cũ có chuyển hướng tự động (kể cả khi mục được gỡ trong lúc ẩn) và ở
    link xem trước đã phát; câu trả lời không nói lý do, cơ quan, tiêu đề. Vắng mặt ở danh sách, tìm kiếm, trang chuyên mục / tác giả, sitemap, feed,
    hreflang, `published_entries` (menu, bình luận). Website không thấy nút của mục: vẫn 404. Chuyển hướng TAY trỏ tới bài bị ẩn vẫn trả đích,
    và địa chỉ đích trả 451. Module không có bộ nhớ đệm bài. CDN được phép phát bản cũ tối đa 60 giây (`AUTOXIDE_HTTP_PUBLIC_CACHE_SECONDS`) rồi thêm 300 giây trong lúc hỏi lại
    (`stale-while-revalidate` của core); menu giữ thêm tối đa `APP_MENUS_PUBLIC_CACHE_SECONDS`. Muốn mất ngay thì website xoá cache khi nhận event
    `content.entry_restricted` (mang địa chỉ đã đăng). RFC 7725 khuyên nêu chi tiết yêu cầu và header `Link: rel="blocked-by"`: cố ý không theo, để
    không lộ yêu cầu của cơ quan hay người khiếu nại.
  - **Đang ẩn thì không** đăng, xoá, chuyển nút, dịch, phát link xem trước (409 `content.entry_restricted`). Sửa nháp, gỡ, lưu trữ, chuyển trang
    được: không đưa nội dung trở lại. Lịch đăng đang chờ bị huỷ, lịch gỡ giữ nguyên. Địa chỉ đang đăng và các địa chỉ cũ của mục đang ẩn
    bị giữ (`restrictions_hold.rs`, so theo địa chỉ đầy đủ, qua cả trang, bài viết và hai phạm vi chuyển hướng): không đăng mục khác, không đặt / sửa / xoá chuyển
    hướng ở đó được, và chính mục đó không rời đi nếu làm lộ thứ đang bị nó che: bài viết cùng địa chỉ, chuyển hướng tay, chuyển hướng tự động của trang khác
    (409 `content.restricted_address_used`; đổi địa chỉ hay xoá thứ kia trước). Đổi tiền tố website mà để thứ khác hiện ra ở địa chỉ của mục đang ẩn cũng bị từ chối với mã đó. Bị từ chối thì bài vẫn trả 451, không hiện ra.
    Trước khi ghi, máy chủ tính lại câu trả lời ở từng địa chỉ đang giữ cho TỪNG website (`restrictions_view.rs`: tiền tố, nút thấy được, tiền tố từng dùng của riêng nó), nên thứ của website khác không cản việc gỡ. Chuyển mục sang nút khác cũng qua kiểm này: địa chỉ giữ nguyên nhưng website kia bắt đầu thấy nó và các địa chỉ cũ của nó.
    Chuyên mục / thẻ nhường mục bị ẩn ngay lúc tra (`public_resolve.rs`): ở địa chỉ phải trả 451 thì vẫn 451 dù chuyên mục đứng trước. Không chặn ở lúc ghi vì chuyên mục tự hiện khi có bài đầu tiên (đăng, gắn chuyên mục, chuyển nút, gỡ ẩn bài khác), mà gỡ ẩn thì
    không được từ chối. Cái giá: chuyên mục có TRANG ở đúng địa chỉ đó (chỉ khi nó nhận tiền tố bài viết từng dùng, và trùng slug) trả 451 tới khi gỡ ẩn; đổi slug là hiện lại. Tạo, đổi slug hay đổi cài đặt mà đưa trang chuyên mục vào đó thì vẫn từ chối, để người làm biết.
    Không qua kiểm này: người vận hành đổi tiền tố bằng biến môi trường, gộp hai khách, dời nút trong cây tổ chức, và website chỉ gắn tên miền mà không khai trong `content.sites`. Đổi ngôn ngữ mặc định thì được, dù địa chỉ không có mã ngôn ngữ khi đó dẫn tới bản dịch không bị ẩn. Chuyển hướng tay đặt ở địa chỉ cũ từ TRƯỚC lúc ẩn vẫn thắng. Không chặn được việc chép chữ sang một bài mới ở địa chỉ khác.
  - **Khắc phục:** `lift-and-publish` gỡ ẩn và đăng bản nháp đã sửa trong một transaction, nên bản vi phạm không hiện lại. Tách endpoint với `lift` vì
    đăng là biên tập thường, không được chạy khi khách chỉ đọc.
  - **Quyền:** `content.restrictions.manage` (ẩn) tách khỏi `content.publish`; `content.restrictions.lift` (gỡ ẩn, xoá bản gốc) là quyền riêng, mức rủi ro cao. Đọc sổ:
    một trong hai. Mọi việc cần thêm `content.read`, vì sổ mang nguyên văn bài. Agent gỡ ẩn hay xoá bản gốc phải có người duyệt (REST `approval = "agent"`, tool
    MCP từ chối và chỉ sang REST), và lần duyệt gắn với đúng phiên bản ở `If-Match`: agent bỏ trống hay gửi `*` thì 428, mục đổi sau khi duyệt thì 412 (core). Còn hở như mọi module: client MCP dùng API
    key loại `human` được core coi là người. Ẩn và gỡ ẩn chạy khi khách chỉ đọc hay nút đang khoá.
  - **Gỡ ẩn** phải có lý do; lệnh theo yêu cầu của cơ quan phải thêm căn cứ được hiện lại (`lift_basis`).
  - **Sổ** giữ nguồn, căn cứ, cơ quan, kênh nhận, số văn bản, giờ nhận, hạn, ai ẩn / gỡ và lúc nào, nguyên văn bản đang đăng lúc ẩn. Sống lâu hơn mục, giữ
    24 tháng sau khi gỡ ẩn rồi job `content.clean_restrictions` xoá; ID người làm ở lại cả khi tài khoản bị xoá, tới hết hạn đó. Event mang ID, nguồn, loại, hạn và địa chỉ
    đã đăng (để xoá cache); căn cứ, cơ quan, lý do, ghi chú không ra webhook / nhật ký. `POST /restrictions/{id}/erase-content` xoá hẳn bản gốc trước hạn cho người có quyền
    đòi huỷ bỏ: chỉ sau khi đã gỡ ẩn (trước đó là chứng cứ), phải nêu lý do, sổ ghi ai xoá. Địa chỉ trong event đã phát thì không thu lại được.
  - **Chữ tự do trong sổ: giữ làm hồ sơ pháp lý, có thời hạn tự xoá (chủ dự án, 29/12/2026).** Căn cứ, số văn bản, ghi chú, lý do gỡ, căn cứ hiện lại, lý do xoá có thể nêu tên người khiếu nại. Yêu cầu xoá dữ liệu cá nhân và
    `erase-content` không xoá chúng. Cách làm (`restrictions_clean.rs`):
    - Job `content.clean_restrictions` (mỗi ngày, mọi khách, mọi database) làm rỗng các ô đó 12 tháng sau khi GỠ ẨN; `APP_CONTENT_RESTRICTION_TEXT_MONTHS` nhận 12–24. Đếm từ lúc gỡ vì lệnh còn hiệu lực thì vụ việc chưa xong; lệnh chưa gỡ không bao
      giờ bị xoá chữ. Lý do xoá nguyên văn được ghi sau lúc gỡ nên đếm riêng, từ lúc nguyên văn bị xoá; cả dòng chờ nó, kể cả quá 24 tháng.
    - Ở lại tới hạn 24 tháng của cả sổ: ID, nguồn, loại vi phạm (danh sách đóng), kênh, mọi mốc giờ, người xử lý, tiêu đề, địa chỉ, nguyên văn bài, và tên cơ quan khi chính cơ quan yêu cầu. Ô `authority` của lệnh theo khiếu nại hay tự phát hiện cũng là chữ gõ
      tuỳ ý nên xoá cùng. Câu trả lời có `text_erased`; không thêm cột, vì căn cứ bắt buộc phải khai nên ô đó rỗng nghĩa là đã xoá.
    - Khác `catalog`: sổ ẩn của `catalog` giữ chữ tới khi xoá cả dòng, 24 tháng sau khi gỡ ẩn, cũng là có thời hạn và trên mức luật đòi. `content` xoá chữ sớm hơn vì khiếu nại về bài viết (danh dự, đời tư) hay nêu tên người, còn sổ của `catalog` nói về hàng hoá.
    - Tách, gộp: sổ đi theo nút nên mỗi lệnh chỉ ở một khách, và hạn vẫn đếm từ lúc gỡ ẩn.
    - Bản xuất nói rõ (`kept_after_erasure`): trong từng dòng sổ với tài khoản đã xử lý; với người không có tài khoản thì báo khi sổ còn chữ, để nhân sự tự tra sổ: máy không biết tên ai nằm trong ghi chú. Không đưa chữ trong sổ ra bản xuất. Danh mục
      lưu trữ của `privacy` (`content.restrictions`) cũng ghi vậy. Lời báo nêu hạn đang đặt trên máy chủ, và tách mức luật (ít nhất 12 tháng) với mức chương trình chọn (24).
    - Còn hở: người khiếu nại CÓ tài khoản không thấy lời báo đó trong bản xuất của mình, chỉ có danh mục lưu trữ nói. Core đếm mỗi chữ ở cấp ngoài bản xuất tài khoản là một mục chưa xoá, nên đặt lời báo ở đó thì mọi tài khoản đều thành "còn dữ liệu". Người xử lý
      yêu cầu xoá của họ tra sổ ẩn và báo cho họ (Luật 91/2025/QH15 Điều 14 khoản 5).
    - Bản sao lưu của database còn chữ cũ tới khi bản sao lưu hết hạn.
  - **Lùi m0024** gỡ hẳn các mục đang ẩn khỏi website (bản cũ không biết cờ nên sẽ hiện lại chúng) và mất sổ: xuất sổ ra trước. Trang con đang đăng của một trang
    bị gỡ như vậy vẫn đọc được, nhưng phải đăng lại trang cha trước khi đăng lại trang con.
  - **Ảnh của bài bị ẩn** thôi mở được bằng địa chỉ riêng (mục "Đóng ảnh theo bản ghi"); câu trả lời của lệnh ẩn nêu ảnh nào vẫn mở (`visible_images`) để người
    xử lý ẩn nốt bài kia hay đổi file thành riêng tư. Bài bị ẩn hay lưu trữ từ TRƯỚC bản này: ảnh vẫn mở, đóng tay như trước (`DELETE /files/{id}/public`, sổ liệt kê
    `image_ids`).
  - **Chưa làm / việc của người vận hành:** sổ chỉ giữ ID ảnh, bài bỏ ảnh rồi thì file có thể bị xoá theo người tải lên, cần làm chứng cứ thì tải về; bản dịch là mục riêng, phải ẩn từng bản
    (câu trả lời của lệnh ẩn nêu bản dịch còn hiện, `visible_translations`); chưa có hàng việc "yêu cầu chưa xử lý" (ẩn là ghi luôn), báo kết quả
    cho cơ quan và báo người khiếu nại làm ngoài hệ thống. Banner, chuyên mục, hồ sơ tác giả vi phạm: sửa hay tắt trực tiếp, không có 451.
  - **Căn cứ (do AI rà 22/12/2026).** Đọc nguyên văn ở bản Công báo hoặc bản ký số trên datafiles.chinhphu.vn, trừ chỗ ghi "suy luận". NĐ 147/2024, 333/2026,
    330/2026, 356/2025, Luật 116/2025, 91/2025: link ở mục `engage`.

    | Văn bản, điều (hiệu lực) | Nội dung | Module phải làm |
    | --- | --- | --- |
    | NĐ 147/2024 Điều 20, Điều 24 khoản 4 (25/12/2024) | MỌI trang thông tin điện tử (cả trang nội bộ của doanh nghiệp) phải ngăn chặn, gỡ bỏ chậm nhất 24 giờ từ khi cơ quan có thẩm quyền yêu cầu "bằng điện thoại, văn bản hoặc qua phương tiện điện tử". Biện pháp ngăn chặn chỉ được gỡ sau khi vi phạm đã được xử lý theo yêu cầu của cơ quan (câu này nói về biện pháp kỹ thuật của cơ quan; lấy làm chuẩn cho việc hiện lại) | Căn cứ chính. Gỡ ẩn phải có `lift_basis`. Ghi cơ quan (bắt buộc), kênh nhận, số văn bản (không bắt buộc vì có thể gọi điện), giờ nhận, hạn tính sẵn |
    | Luật 116/2025/QH15 Điều 14 khoản 1, 4 (01/7/2026); NĐ 333/2026 Điều 11 khoản 2 điểm b (19/8/2026) | Người soạn thảo, đăng tải và chủ quản hệ thống thông tin phải gỡ khi lực lượng chuyên trách yêu cầu; không nêu số giờ | Dùng hạn 24 giờ ở trên |
    | Luật 116/2025 Điều 25 khoản 2 điểm b; NĐ 333/2026 Điều 16 khoản 4 điểm b | Doanh nghiệp cung cấp dịch vụ trên mạng: 24 giờ, 06 giờ khi khẩn cấp đe doạ an ninh quốc gia. Website tự đăng bài có thuộc nhóm này không thì luật không nói rõ | Cờ `urgent` = 6 giờ, áp cho mọi website |
    | NĐ 147/2024 Điều 34 khoản 4 (trang tổng hợp), Điều 35 khoản 5, 8 (mạng xã hội) | Tự phát hiện: 24 giờ (cả hai loại trang). Khiếu nại của người dùng: 48 giờ (chỉ mạng xã hội). Không buộc trang nội bộ | Lấy làm hạn NỘI BỘ cho mọi website |
    | [Bộ luật Dân sự](https://congbao.chinhphu.vn/van-ban/luat-so-91-2015-qh13-18397.htm) Điều 34 khoản 3, 5 (01/01/2017) | Thông tin xâm phạm danh dự phải được gỡ, cải chính ở chính nơi đăng; bản cất giữ phải được huỷ bỏ; không nêu thời hạn | Loại `defamation`; có lệnh xoá hẳn bản gốc |
    | [Luật SHTT hợp nhất](https://datafiles.chinhphu.vn/cpp/files/vbpq/2026/10/160-vbhn-vpqh.signed.pdf) Điều 198b (01/4/2026); [NĐ 17/2023 hợp nhất](https://datafiles.chinhphu.vn/cpp/files/vbpq/2026/9/6154-vbhn-bvhttdl.signed.pdf) Điều 110–114 | Quy trình gỡ 72 giờ, phản đối, khôi phục cho bên lưu trữ nội dung DO NGƯỜI DÙNG đưa lên | Suy luận: không buộc website tự đăng bài, nên không tự khôi phục; loại `intellectual_property`, hạn 48 giờ như mọi khiếu nại |
    | Luật 91/2025/QH15 Điều 14, 16; NĐ 356/2025 Điều 5 khoản 4 (01/01/2026) | Đăng trên website là công khai dữ liệu cá nhân; yêu cầu xoá: phản hồi 02 ngày làm việc, xong trong 20 ngày | Loại `privacy`: ẩn trước, sửa hay xoá sau; sổ yêu cầu ở `privacy` của core |
    | [Luật TMĐT 122/2025/QH15](https://congbaocdn.chinhphu.vn/180507251028987904/2026/1/27/122signed-17694826033991158478619.pdf) Điều 15, 16 và [NĐ 248/2026](https://congbaocdn.chinhphu.vn/180507251028987904/2026/7/18/469983-1784195076_v1_1784336573_signed.pdf) (01/7/2026); [NĐ 342/2025](https://congbaocdn.chinhphu.vn/180507251028987904/2026/1/22/342cpsigned-1769065009231106015785.pdf) Điều 18 khoản 2 (15/02/2026) | Thông tin hàng hoá vi phạm, quảng cáo vi phạm: gỡ trong 24 giờ khi cơ quan yêu cầu | Cùng hạn 24 giờ |
    | NĐ 333/2026 Điều 16 khoản 6, Điều 20 khoản 3 | Doanh nghiệp cung cấp dịch vụ trên mạng viễn thông, Internet: giữ nhật ký xử lý thông tin được đăng tải ít nhất 12 tháng | Áp cho mọi khách cho chắc. Giữ sổ 24 tháng (chọn cho khớp `engage`); không cho xoá mục đang bị ẩn. Chữ tự do: 12 tháng, không cho đặt ngắn hơn (do AI rà 29/12/2026, đọc bản Công báo) |
    | Luật 91/2025/QH15 Điều 3 khoản 3, Điều 14 khoản 1 điểm b, c (01/01/2026) (do AI rà 29/12/2026, đọc bản Công báo) | Chỉ lưu dữ liệu cá nhân trong thời gian phù hợp với mục đích; xoá khi xong mục đích hay hết hạn lưu. Luật và NĐ 356/2025 không nêu số tháng cho hồ sơ gỡ nội dung | Mặc định đúng mức tối thiểu 12 tháng của NĐ 333/2026, trần là hạn của cả sổ |
    | Luật 91/2025/QH15 Điều 14 khoản 2, 5, Điều 19 khoản 1 (01/01/2026) (do AI rà 29/12/2026, đọc bản Công báo) | Được không xoá theo yêu cầu khi thuộc trường hợp ở Điều 19; không xoá được vì lý do chính đáng thì phải báo cho người đó | Coi sổ ẩn thuộc điểm a (bảo vệ quyền, lợi ích hợp pháp) và điểm c (phục vụ quản lý nhà nước): suy luận. Bản xuất báo phần được giữ |
    | NĐ 330/2026 Điều 12, 29, 32 (19/8/2026; mức cá nhân, tổ chức gấp đôi) | Trang không gỡ khi cơ quan yêu cầu: 20–30 triệu, có thể đình chỉ 01–03 tháng; chủ quản hệ thống không xoá: 25–50; doanh nghiệp dịch vụ mạng quá hạn: 50–70 | Hạn nằm trong sổ (`due_at`) |

    [Luật Báo chí 126/2025/QH15](https://congbaocdn.chinhphu.vn/180507251028987904/2026/1/26/l126signed-17694142428611017432254.pdf) Điều 34–36 chỉ buộc cơ quan báo chí. Không tìm
    thấy quy định bắt báo lý do cho người đọc, hay cấm nói có yêu cầu gỡ: chọn không nói. Không thấy văn bản 11–12/2026 nào sửa các văn bản trên (Công báo tới số 438, danh
    sách của Chính phủ tới 447); [NĐ 444/2026](https://datafiles.chinhphu.vn/cpp/files/vbpq/2026/12/444_2026_ndcp_17122026-signed.signed.pdf) (đọc bản ký 26/12/2026) chỉ thay NĐ 98/2020, NĐ 24/2025 và bỏ Điều 3 NĐ 17/2022, không sửa văn bản nào ở trên; tên các số 408, 446 chưa thấy, vbpl.vn không vào được từ môi trường này.

- **Thông báo** (`notice.rs`, 24/12/2026; qua `notifications` "nếu có", hộp thư ứng dụng và email): `content.reviews_waiting` (bài chờ duyệt) `content.schedules_failed` (lịch đăng / gỡ không chạy được) và `content.links_lost` (mục "Dời nút"). Không nêu tiêu đề, không nêu số lượng.
  - **Gộp không cần bảng:** việc đầu tiên trong một khung (1 giờ với bài chờ duyệt, 10 phút với lịch hỏng) xếp một job chạy một phút sau khi hết khung; khoá của job là khung đó nên tối đa một lượt báo mỗi khung mỗi loại. Nhịp một giờ: (chủ dự án, 24/12/2026)
  - **Người nhận:** người giữ `content.publish` với tới một nút có việc, mỗi người một tin dù bao nhiêu nút. Ai lúc hẹn không giữ `content.publish` (chỉ có `publish_own`) thì nhận tin riêng khi lịch của mình hỏng.
  - Vẫn báo khi gói của khách chỉ đọc. Tách khách: lượt báo đang chờ ở lại khách cũ và không thấy bài của nhánh nữa, nên khách mới tự xếp lại một lượt cho bài gửi duyệt, lịch hỏng từ 3 giờ trước lúc tách và bài đang mất chuyên mục vì dời nút. Đúng một lần cho mỗi lượt tách, kể cả khi module được bật lại muộn: lượt tách để lại một dấu (`content_split`, m0034) và việc dọn sau tách lấy nó đi. Việc khách cũ vừa báo xong thì được nhắc lần nữa: thừa một tin còn hơn sót.
  - **Trang quản trị phải có** `/content/reviews`, `/content/schedules?status=failed` và `/content/entries?lost_links=true&org_id=<nút>`.
- **Nhập / xuất CSV** (`sheets.rs`, 24/12/2026): nhập bằng `POST /entries/import`, `POST /terms/import` và hai tool MCP; xuất bằng khung của core, exporter `content.entries`, `content.terms`.
  - Không dùng khung nhập của core (lý do và điều kiện chuyển sang: mục "Sáu thứ phủ đủ"). **Một transaction cho cả file,** tối đa 500 dòng và 10 MiB; có dòng sai thì không ghi gì, lỗi `lines.<dòng>.<cột>`, tối đa 100 lỗi. Chạy thử là ghi thật rồi bỏ.
  - **Khớp dòng:** bài và trang theo (loại, ngôn ngữ, slug); chuyên mục và thẻ theo khoá, mỗi ngôn ngữ một dòng. Khoá là slug ở ngôn ngữ mặc định; thứ chưa có tên ở ngôn ngữ đó thì `en:<slug>`, vì slug chỉ duy nhất trong một ngôn ngữ. Ô trống giữ nguyên, nên file không xoá được giá trị nào. Nhập lại cùng file không đổi gì, không có event.
  - File không đăng, không gỡ, không đổi slug đã có, không dời trang, không chuyển nút; mục mới luôn là nháp, cột `status` bị bỏ qua khi nhập. Dời chuyên mục bằng cột `parent` thì được. Dòng của cha được ghi trước dòng của con dù đứng đâu trong file; chia file thì cha phải ở cùng phần hay phần trước. Chữ của chuyên mục, thẻ và việc gắn chúng vào bài đang đăng có hiệu lực ngay, đúng quyền như REST.
  - Cột `version` như `If-Match`: chỉ dòng thật sự đổi gì mới bị từ chối (`stale`). Có chữ `v` đứng trước để bảng tính không lưu thành `1.79E+15`. Sang khách khác thì xoá cột `org_id` và `version`. File chuyên mục không có cột này nên ghi đè.
  - Mục của nhánh khác bị từ chối trước mọi so sánh, cùng một câu, để không đoán được nội dung; chuyên mục, thẻ, trang cha của nhánh khác báo y như không có.
  - `body` là JSON như REST, hay chữ thường (mỗi dòng một đoạn); cả hai qua đúng bộ kiểm thân bài. Ô chắc chắn quá trần, dòng quá số cột: từ chối trước khi dựng gì, vì dữ liệu dựng ra tốn bộ nhớ gấp nhiều lần chữ trong file. Bảng tính cắt ô ở 32.767 ký tự: ô JSON bị cắt thì dòng báo lỗi, ô chữ thường bị cắt thì không phát hiện được.
  - Nội dung do agent nhập mang nhãn `ai_generated`. Mỗi mục nhập phát đúng các event mà bộ quét nội dung nghe.
  - **Xuất** (26/12/2026; phần chung ở mục "Sáu thứ phủ đủ"): bộ lọc của bài và trang là loại, ngôn ngữ, trạng thái, đơn vị, ngày tạo (`created_from`, `created_to`: ngày UTC, tính cả hai đầu); của chuyên mục và thẻ là loại, đơn vị. Trang 50 mục, vì mỗi thân bài
    có thể tới 512 KiB. Dòng theo thứ tự tạo, nên cha có thể đứng sau con khi đã dời: nhập cả file thì không sao, chia file quá 500 dòng thì để cha ở phần trước. SEO, ảnh, tác giả, nhóm bản dịch không vào file.

## Module `menus`

- **Tách / gộp khách:** menu theo nút của nó, mục theo menu, ảnh ô nổi bật theo menu. Mục trỏ tới bài hay chuyên mục ở lại khách cũ thì website bỏ qua, như
  khi bài bị gỡ.
- **Mục trỏ tới hàng hoá (K13, m0006, `catalog_pages.rs`):** `catalog: {kind, id}` với `kind` là `product`, `category`, `brand`, `collection`; lưu `catalog_kind` + `catalog_id`, chỉ ID. Nhãn để trống thì
  lấy tên hiện tại.
  - `catalog` là module "nếu có" (`Manifest::optional`, core 0.5.0): không cài thì mọi thứ khác chạy như thường, tạo mục như vậy trả `unsupported`, mục có sẵn khuất trên website. Chiều phụ thuộc: `menus` → `catalog` → `content`,
    `menus` → `content`; không module nào gọi ngược.
  - **Công khai:** một lần hỏi `Catalog::public_pages` cho cả menu, theo website đang hỏi. Luật "đang hiện" là đúng các điều kiện của trang công khai trong `catalog`, không chép lại ở đây: ẩn, ẩn vì lý do pháp lý, danh mục cha ẩn, nháp, ngừng bán, thùng rác,
    ngoài khung giờ, thiếu chữ ở ngôn ngữ của menu, của nhánh khác thì mục mất kèm mục con, và câu trả lời không để lại tên hay ID. Sản phẩm phải ĐANG BÁN như ở danh sách: hàng ngừng bán còn trang riêng nhưng menu không mời mua nó.
  - **Lúc chọn** (`Catalog::linkable_pages`): của nút menu hay nút trên nó, VÀ người sửa có `catalog.read` ở nút của thứ đó, hoặc website của nút menu đang hiện nó (ai cũng xem được rồi: chi nhánh chọn được danh mục chung). Mọi trường hợp khác
    báo cùng một câu `not_found`, để không dò được hàng của nhánh khác hay hàng chưa mở bán.
  - Khoá bộ nhớ đệm có thêm khoá website: hai website cùng nút có thể khác tiền tố của `catalog`. Hạn cache chỉ tính trên mục đang hiện, để không lộ giờ badge của mục đang bị giấu.
  - Danh mục hàng chưa có "tự liệt kê danh mục con" như `auto_children` của chuyên mục: chưa ai cần, thêm khi có yêu cầu.
- **Xoá bộ nhớ đệm theo event** (`forget.rs`): bài, trang, chuyên mục, hàng hoá, cài đặt đổi thì menu của khách được dựng lại; giao lại event chỉ xoá lần nữa. Event tới MỘT tiến trình, nên các tiến trình khác vẫn chờ hết
  `APP_MENUS_PUBLIC_CACHE_SECONDS`. Bộ sưu tập hết giờ thì bản đang giữ hết hạn đúng lúc đó, cả ở CDN; bộ sắp mở thì hiện sau tối đa một thời hạn (không đưa giờ mở vào hạn cache: đó là thứ chưa công khai).
- **Giữ ảnh ô nổi bật** (`pictures.rs`): file gắn vào `menus.menu:<id>` sau mỗi lần ghi menu, bằng quyền người ghi; không gắn được thì menu vẫn lưu và lần
  ghi sau thử lại. Nhờ vậy ảnh không mất theo tài khoản người tải lên và đi theo menu khi tách khách. Bỏ ảnh hay xoá menu chỉ gỡ liên kết, không đóng
  file: ảnh lấy từ thư viện, nơi khác có thể đang dùng mà không gắn.
- **Nhiều website theo nút tổ chức (M9, m0005, `scope.rs`, đi cùng `content` C16):**
  - `menus_menu.org_id` (gốc = cả khách, như `content`; menu cũ về gốc trong m0005); mục đi theo menu. Menu duy nhất
    theo (khách, nút, vị trí, ngôn ngữ): mỗi website một `header`. Index `(tenant_id, org_id, id)` cho danh sách.
  - Permission `menus.*` thành `ScopedPermission`: handler chốt sớm `may_attempt`, service kiểm nút của menu (đọc
    `require_at`, ghi đọc menu TRONG transaction rồi `require_write_at` trước khi khoá / kiểm phiên bản), danh sách
    `principal.scope`; REST và MCP cùng service. Ngoài phạm vi đọc: 404 `menus.menu_not_found`; đọc được mà không ghi
    được: 403. Tạo menu: `org_id` hay nút duy nhất người gọi được ghi.
  - Mục chỉ trỏ tới bài / chuyên mục của nút menu hay nút trên nó (website của menu thấy được), hỏi `content` qua
    `Content::entry_unit` và `TermInfo.org_id`; của nhánh khác báo như không có.
  - Công khai: `?site=<khoá>` (cùng cài đặt `content.sites`, tra qua `Content::site`) → menu của nút website, không có
    thì của nút trên gần nhất (gốc cuối cùng); trong một nút, ngôn ngữ hỏi trước ngôn ngữ mặc định (một câu SQL cho mọi
    ứng viên). Mục trỏ tới bài / chuyên mục (cả chuyên mục con tự liệt kê) website không thấy bị bỏ. Chuyên mục con
    lọc theo nút của website, và chỉ lấy chuyên mục có bài đang đăng website thấy được trong cây con của nó, NGAY trong `content`
    (`Content::children_of_categories_in`), trước giới hạn `auto_children`: con của website khác hay chuyên mục trống không chiếm chỗ.
    Mục trỏ THẲNG một chuyên mục trống vẫn hiện: người sửa menu tự chọn. Không gửi `site`: theo nút của tên miền (luật ở `content` C16), không thì menu của nút gốc như trước. Khoá lạ / sai dạng: 404 `menus.site_not_found`.
  - Bộ nhớ đệm M7 khoá theo (khách, chuỗi nút ĐÃ TRA của website và cách nó ghép địa chỉ, vị trí, ngôn ngữ ứng viên): website được tra trước bộ
    nhớ đệm (cài đặt có cache của core, tra cây một câu theo index), nên đổi `content.sites` hay đổi cây tổ chức có hiệu
    lực ngay, hai website không dùng chung bản; không `site` có khoá riêng. Ghi menu vẫn xoá mọi khoá của khách. Lỗi
    (website lạ / sai dạng) không cất; số khoá vẫn có trần. Khoá sai dạng (cả rỗng): 400 `menus.site_invalid`, không
    phản chiếu giá trị.
  - Không gửi `site`: mục của menu gốc không lọc theo nhánh (như `content`: không `site` là cả khách) — mục tạo trước
    M9 có thể trỏ tới bài của một nhánh vẫn hiện; gửi `site` thì luôn lọc. Đích của mục được kiểm ngoài transaction
    ghi (hỏi module khác, không chung transaction được); chiều công khai có `site` lọc lại nên không lộ.

- Một menu (`menus_menu`) duy nhất theo (khách, nút tổ chức, `location`, `locale`; nút từ M9); mục (`menus_item`) lưu cây bằng `parent_id` +
  `position`, tối đa 4 cấp và 200 mục. Mọi giới hạn kiểm trong bộ nhớ (`tree.rs`) trên cây vừa đọc, sau khi khoá menu.
- Phiên bản (`ETag`) là của cả menu: sửa menu hay bất kỳ mục nào đều đổi `menus_menu.updated_at`, và mọi lệnh sửa mục
  mở đầu bằng `UPDATE … SET updated_at` (kèm `If-Match`) — vừa kiểm phiên bản, vừa giữ khoá dòng trên PostgreSQL để
  các lệnh cùng menu chạy nối tiếp (SQLite: transaction ghi đã khoá cả database). Nhờ vậy giới hạn số mục / cấp và
  số thứ tự không bao giờ tính trên dữ liệu cũ. Sửa mục cũng bắt buộc `If-Match` (thiếu: 428).
- Link của mục chỉ nhận danh sách cho phép: `http://` / `https://` kèm host ASCII (không `user@`), hay đường dẫn một
  `/`. Mọi scheme khác (`javascript:`, `data:`, `vbscript:`, `mailto:`…), `//host`, `\`, khoảng trắng, ký tự điều
  khiển, `<>"` bị chặn, ở cả tạo lẫn sửa (`link.rs`). `mailto:` nhận đúng một hộp thư ASCII `a@b.tld` (không `?`, `&`, `%`, `,`, chuỗi trích dẫn: tham số / `%0d%0a` có thể soạn sẵn người nhận khác hay chèn dòng); `tel:` nhận `+` tuỳ chọn rồi 3–20 chữ số ngăn bằng `-` / `.`. Nhãn là văn bản thường, không
  HTML: giao diện phải escape khi in.
- Mục nhóm (tiêu đề) là mục không có cả `url` lẫn `entry_id` (không cột riêng; tạo bằng cách không gửi đích, đổi bằng `heading: true`). Endpoint công khai bỏ nhóm không còn con sau khi đã lọc con (tính đệ quy). `icon` / `highlight` / `badge.tone` lấy từ danh sách cố định (`appearance.rs`), chuỗi rỗng khi sửa là xoá. Badge: chữ 1–40 ký tự, `from` (gồm) / `until` (không gồm) là UTC, tính ở endpoint công khai lúc đọc; quản trị luôn thấy cả badge hết hạn. CDN và bộ nhớ đệm trong tiến trình không giữ menu qua lúc badge bật / tắt kế tiếp (`PublicMenu::changes_at`), nên badge đổi đúng giờ.
- Chữ hiển thị (nhãn mục, chữ badge, tiêu đề / tóm tắt của ô nổi bật) từ chối ký tự điều khiển và ký tự định dạng / vô hình của Unicode (đổi chiều chữ `U+202A–202E`, `U+2066–2069`, rộng bằng 0 `U+200B–200F`, `U+2060–206F`, `U+FEFF`, `U+00AD`, ký tự thẻ…), bằng MỘT hàm chung `rules::is_forbidden_text_char`; endpoint công khai kiểm lại khi đọc ra (nhãn xấu: bỏ mục; badge / ô xấu: bỏ phần đó). Emoji (`U+FE0F`) vẫn nhận; ZWJ cũng bị chặn nên emoji ghép bằng ZWJ không dùng được trong menu. Tên menu (chỉ trang quản trị thấy) chưa áp.
- Ô nổi bật (`feature`, m0003): bốn cột `feature_*` trong `menus_item` (tiêu đề 1–100, tóm tắt ≤300, link, ảnh = ID file của core). Tiêu đề bắt buộc, còn lại tuỳ chọn; link kiểm bằng đúng `link::check` của mục. Sửa mục gửi `feature` là thay cả ô, `remove_feature` là xoá. Module chỉ giữ ID ảnh, không kiểm file khi ghi; endpoint công khai trả thêm `image_url` (`Files::public_urls`, một lần hỏi cho cả menu), `null` khi file không có hay không công khai — ô vẫn hiện, chỉ thiếu ảnh. Địa chỉ nằm trong bộ nhớ đệm menu nên sau khi file thôi công khai còn tối đa một TTL (địa chỉ đó đã trả 404).
- Ngôn ngữ đã gỡ khỏi danh sách cho phép (`menus.locales`) thì endpoint công khai không phát menu của nó nữa: hỏi tới nó rơi về ngôn ngữ mặc định như khi thiếu menu (không 404 riêng: cùng một đường với thiếu menu của M2 / M9); menu cũ vẫn còn trong database (quản trị xem được). Bộ nhớ đệm M7 khoá theo ngôn ngữ đang hiệu lực nên không trả bản của ngôn ngữ đã gỡ.
- Mục trỏ tới bài viết / trang giữ `entry_id`; nhãn được để trống (lưu chuỗi rỗng, chỉ với mục bài — mục link / nhóm vẫn bắt buộc nhãn). Endpoint công khai gọi `content::api::Content::published_entries` MỘT lần cho cả menu (không đọc bảng của `content`) và chỉ giữ mục có bài ĐANG ĐĂNG: nháp / lưu trữ / đã xoá bị bỏ kèm mục con, nên `entry_id` bài chưa đăng không lộ. Nhãn trống thì lấy tiêu đề bài đã đăng; `href` do `content` ghép theo quy ước của website đang hỏi (`SiteAddresses`: cây trang cha con, tiền tố từng loại, tiền tố ngôn ngữ). Bài khác ngôn ngữ với menu thì BỎ (so sau khi chuẩn hoá hoa / thường): menu `vi` không trỏ ra trang `en`. Kiểm tồn tại khi tạo / sửa mục vẫn qua `Content::entry_exists` (nháp được phép trỏ tới: soạn menu trước khi đăng bài).
- Endpoint công khai không cần đăng nhập, chỉ trả nhãn, địa chỉ, `entry_id` (không id menu, thời gian, người tạo), không
  rơi về ngôn ngữ khác (M6). Dùng `http::PublicCache::revalidate` (`Cache-Control: public, no-cache`) để lớp cache của
  kernel đổi thành chính sách CDN và thêm ETag; menu có badge sắp bật / tắt thì `revalidate_for` tới đúng lúc đó.
- Bộ nhớ đệm menu công khai (M7, `public_cache.rs`): trong tiến trình, khoá (khách, `location`, các ngôn ngữ ứng viên: ngôn ngữ hỏi còn được phép rồi ngôn ngữ mặc định; kèm website ở M9), sống `APP_MENUS_PUBLIC_CACHE_SECONDS` giây (0–3600, mặc định 30: đủ hạ tải khi website đông người mà bài gỡ / đổi slug bên `content` chỉ trễ nửa phút; 0 = tắt), tối đa 1000 khoá (đầy thì bỏ khoá hết hạn rồi cũ nhất). Mọi lần ghi menu / mục của khách (tạo, sửa, xoá, chuyển, sắp lại) xoá HẾT khoá của khách đó sau commit — thô hơn "đúng khoá" nhưng đúng khi menu ngôn ngữ A mới tạo phải thay bản đang rơi về ngôn ngữ mặc định; một bộ đếm lần ghi theo khách chặn kết quả dựng dở trước lần ghi bị cất sau nó. Thay đổi bên `content` hay `catalog` thì event xoá (K13, `forget.rs`); đổi cài đặt ngôn ngữ của khách có hiệu lực ngay (đổi khoá). Lớp cache CDN của core vẫn giữ bản cũ tối đa một thời hạn của nó. Chạy nhiều tiến trình song song: ghi ở tiến trình này không xoá cache tiến trình kia — chỉ TTL đảm bảo. Bản đã cất mà một badge vừa tới lúc bật / tắt thì dựng lại, không chờ hết TTL.
- `menus` cần `content` chạy: `AUTOXIDE_MODULES` tắt `content` thì phải tắt cả `menus`.
- Tool MCP từng mục (`add_menu_item`, `update_menu_item`, `delete_menu_item`, `tools_items.rs`): một lần gọi đúng hàm service của REST, `menus.write`, bắt buộc `version` (như `If-Match`); `badge` / `feature` nhận đối tượng JSON cùng tên trường như thân REST (tool không lồng schema), sai dạng là lỗi kiểm dữ liệu. `delete_menu_item` đánh dấu `destructive` (xoá cả mục con). Chuyển chỗ một mục dùng `replace_menu_items`; đổi tên, vị trí menu dùng `update_menu`.
- **Không gửi thông báo:** mọi thay đổi do người làm và thấy ngay, không có hàng việc chờ; mục trỏ tới bài hay hàng đã gỡ thì website tự bỏ.
- **Không nhập / xuất file:** một menu tối đa 200 mục, dạng cây, trỏ tới ID riêng của khách nên không thành bảng tính được và mang sang khách khác thì hỏng link; đọc / ghi đủ qua API và tool MCP. (chủ dự án, 24/12/2026)
- Không có dữ liệu cá nhân trong `menus`; không có căn cứ pháp lý riêng cần ghi (không thuế / hoá đơn / thanh toán).
  Nội dung do người quản trị nhập và hiển thị cho khách truy cập nên đã có kiểm link ở trên.


- Thân bài (`body`) là JSON ProseMirror / Tiptap, lưu dạng chữ trong cột `text` (không `jsonb`: một kiểu cho cả SQLite
  và PostgreSQL; module không truy vấn vào trong thân bài). Không lưu HTML: website dựng từ JSON và coi mọi chuỗi là
  chữ thường. Máy chủ từ chối mặc định — chỉ nhận node, mark, thuộc tính trong danh sách (`modules/content/src/body.rs`);
  link chỉ đường dẫn trong site, neo, hay scheme `http`, `https`, `mailto`, `tel`; ảnh chỉ giữ id file của core; nhúng
  chỉ dạng nhúng được (`/embed/<id>` của YouTube, `player.vimeo.com/video/<id>`), không trang thường hay trang chuyển
  hướng của các host đó. Nhận thêm `target` (`_blank`), `rel`, `class` (null) của link vì Tiptap gửi
  mặc định — chỉ ở dạng vô hại.
- Giới hạn thân bài (512 KiB, 32 cấp, 20000 node), tốc độ đọc 238 chữ / phút và danh sách host nhúng là hằng số trong
  `body.rs`, chưa là cấu hình: chưa có nhu cầu đổi theo site. Khi cần thì khai `Setting` (`APP_CONTENT_…`) cùng chỗ
  cấu hình của module.
- Danh sách mục không đọc và không trả `body` (có thể tới 512 KiB mỗi mục; đọc qua record `EntryListing` thiếu cột
  `body`), chỉ `word_count` / `reading_time_minutes`; xem một mục thì có. Event không giữ thân bài, chỉ `word_count`
  và `body_fingerprint` (FNV-1a 64 bit) để người nhận biết thân bài có đổi.
- Ảnh trong thân bài mới kiểm id đúng dạng UUID chuẩn (chữ thường, có gạch nối); kiểm file có thật và công khai làm khi
  đăng bài (C13).
- **Giữ ảnh khi tài khoản người tải lên bị xoá** (`held_files.rs`): `files` xoá hẳn mọi file của người đó, kể cả đang công khai,
  trừ file gắn vào bản ghi của module khác. Nên ảnh trong thân bài được gắn vào `content.entry_body:<id mục>` (theo nháp và bản
  đã đăng; phiên bản cũ không giữ ảnh, như SEO), ảnh tác giả vào `content.author:<id hồ sơ>`. Gắn sau khi ghi xong và cố hết
  sức: người gọi gắn được file họ xem được và mọi file ĐANG CÔNG KHAI. File công khai của người khác thì bản ghi chỉ MƯỢN:
  file còn khi tài khoản người tải lên bị xoá, và vẫn mở khi bài bị ẩn hay bị gỡ (bài khác còn dùng nó). Ảnh riêng tư mà người viết không xem được thì
  lệnh ghi vẫn xong, ảnh chưa được giữ, lần đăng (tay hay theo lịch) thử lại. Ẩn vì pháp lý nêu ảnh nào còn mở (`visible_images`); muốn đóng thì người có quyền trên file bỏ công khai nó (`DELETE /files/{id}/public`).
  Chính người trong ảnh tác giả đòi xoá dữ liệu thì ảnh bị đóng đích danh, dù hồ sơ chỉ mượn. Tối đa 200 ảnh gắn mỗi lệnh. Khe hẹp khi bỏ rồi thêm lại ảnh đúng lúc đối chiếu:
  như SEO, lần đăng sau giữ lại. Gỡ theo event của module. Bài có trước bản này: ảnh được giữ từ lần sửa
  thân bài hay đăng lại kế tiếp (chưa phát hành nên không có bước gắn bù).
- **Chữ hiển thị** (tiêu đề, tóm tắt, tên và mô tả chuyên mục / thẻ, tên và giới thiệu tác giả; `text_check.rs`, 28/12/2026) từ chối ký tự điều khiển và ký tự vô hình / đảo chiều, cùng danh sách với SEO, banner. Tóm tắt, mô tả, giới thiệu được xuống dòng. Biểu tượng cảm xúc
  ghép từ nhiều ký tự (`❤️`, `👨‍👩‍👧`) vẫn nhận khi đúng thứ tự của chúng; ký tự ẩn trong lá cờ chỉ nhận ba lá có thật (Anh, Scotland, Wales), vì dãy khác giấu được chữ. Chữ nổi Braille trống (`U+2800`) bị chặn. Chữ đã lưu từ trước vẫn hiện như cũ, chỉ bị hỏi khi sửa đúng ô đó hay tạo bản dịch từ nó. Link trong thân bài từ chối thêm các ký tự đó và phần `người dùng@` trước tên miền, thứ làm người đọc tưởng đang tới một trang khác. Chữ
  trong thân bài thì không chặn: chữ nhiều ngôn ngữ và dán từ nơi khác cần chúng.
- Thân bài cần mảng tới 20000 phần tử, nên request tạo / sửa mục nâng giới hạn mảng của core (mặc định 1000) lên 20000
  (`#[validate(max_items)]`).
- **Dữ liệu về người** (`people.rs`, một kiểu cho cả khi module bật và khi tắt): bản xuất của một tài khoản gồm hồ sơ tác giả liên
  kết, mục họ tạo, phiên bản họ lưu (kể cả ở bài của người khác: ID bài, lý do lưu, lúc lưu, không có chữ của bài), lịch họ hẹn, yêu cầu duyệt họ gửi. Xoá tài khoản bỏ dấu họ ở mọi bảng, kể cả khoá API đã tạo mục
  (`content_entry_ai.creator_key_id`: nối được các mục của một người). Tác giả khách mời không có tài khoản là
  `Subject::Contact(<id hồ sơ>)` của kernel (`SubjectData`): nhân sự xuất / xoá được theo yêu cầu của người đó; module không
  giữ email hay số điện thoại nào. Hồ sơ bị xoá theo cả hai đường đều phát `content.author_deleted` (khi module bật) để nơi giữ
  bản sao bỏ đi, và thôi giữ ảnh: ảnh do chính người đó tải lên mất theo tài khoản; ảnh do người khác tải lên thì
  thôi công khai cùng hồ sơ (mục "Đóng ảnh theo bản ghi"). Còn mở được là ảnh bản ghi khác đang dùng, hay ảnh chưa từng gắn được vào hồ sơ (người lập
  hồ sơ không xem được file): `DELETE /authors/{id}` và tool `delete_author` nêu nó ở `public_photo` (id, địa chỉ; nên trả 200 có thân, không phải 204),
  bản xuất dữ liệu có `photo_public_url` để nhân sự kiểm lại sau khi xoá, và hai đường xoá theo yêu cầu / theo tài khoản ghi log cảnh báo kèm id file. Không đưa id ảnh vào event: nhật
  ký audit không giữ thêm mối nối tới ảnh của người đã xoá.
- Tác giả (`content_author`): hồ sơ công khai nên không che theo quyền; khai `retention` (`content.authors`, giữ tới khi
  xoá), bản xuất dữ liệu theo người dùng và xoá hẳn khi tài khoản liên kết bị xoá. Event không mang tên, slug hay giới
  thiệu (chỉ ID). `user_id` và `photo_file_id` chỉ giữ ID, chưa kiểm còn tồn tại (chưa có trait chung ở `auth` / `files`
  cho việc này trong mốc đang ghim): tài khoản đã xoá mà ai đó gắn lại `user_id` thì hồ sơ ở lại tới khi biên tập viên
  xoá.
- Chuyên mục và thẻ (`content_term`, `content_term_text`, `content_entry_term`): tên / slug / mô tả theo ngôn ngữ ở
  bảng riêng, slug duy nhất theo (khách, loại, ngôn ngữ); chuyên mục có cha, tối đa 5 cấp, chặn vòng, đổi cây chạy
  lần lượt qua một dòng khoá mỗi khách. Quản lý cần `content.manage`; gắn vào bài cần `content.write` (bài đang đăng
  cần thêm `content.publish`, xem mục đăng bài). Sửa term bắt buộc `If-Match`; xoá term không cần (không ghi đè gì). Xoá
  term đang gắn thì gỡ khỏi bài (bài không mất gì); chuyên mục còn chuyên mục con thì không xoá (`content.term_has_children`)
  để không mất cả nhánh do nhầm.
- Chuyển hướng (`content_redirect`): theo (khách, ngôn ngữ), nguồn duy nhất sau khi chuẩn hoá (bỏ query / mảnh, gộp
  `//`, bỏ `/` cuối, giải `%XX` khi an toàn, phân biệt hoa thường như URL); đích là đường dẫn trong site hay URL
  `http(s)` — scheme khác, `//host`, `\`, `user@`, ký tự điều khiển / khoảng trắng / vô hình bị từ chối, và đích lưu chỉ
  gồm ASCII nhìn thấy được (`%XX` cho phần còn lại) để đặt thẳng vào `Location`. Tối đa 5 chuyển hướng liên tiếp, không
  vòng; ghi chuyển hướng chạy lần lượt qua một dòng khoá mỗi khách. Đọc cần `content.read` (như term), ghi cần
  `content.manage`; sửa và xoá bắt buộc `If-Match`. Đích luôn là địa chỉ cụ thể, không trỏ theo id mục (xem mục
  chuyển hướng tự động: máy chủ tự viết lại đích khi địa chỉ của mục đổi). Đích là URL
  tuyệt đối trỏ về chính site (tên miền của khách) chưa được xét khi tìm vòng: module chưa biết tên miền của khách.
  Ghi chú cho C12: đích đã chặn dạng thực thể HTML (`&#47;`, `&sol;`) nhưng khi đưa vào HTML vẫn phải thoát HTML; vòng
  chỉ xét trong một ngôn ngữ, nên nếu website lấy ngôn ngữ từ tiền tố đường dẫn (`/en/…`) thì phải xét lại vòng xuyên
  ngôn ngữ; nguồn chưa chuẩn hoá Unicode NFC (dạng tổ hợp NFD là khoá khác) — tra cứu nên chuẩn hoá NFC trước khi cần.
- Chuyển hướng tự động (`redirects_auto.rs`, m0015): ghi trong CÙNG transaction với việc đổi địa chỉ (gọi từ
  `tree::record_path_changes` và từ đăng / gỡ / lưu trữ / xoá), không qua event bất đồng bộ — người đọc không gặp
  địa chỉ cũ chưa có chuyển hướng, lỗi thì cả việc đổi không xảy ra. Cột `source` (`manual` / `auto`) và `entry_id`
  (mục của chuyển hướng tự động). Luật một câu: mọi chuyển hướng tự động của mục X trỏ THẲNG địa chỉ hiện tại của X —
  X đang đăng ở P thì 301 → P, X không đăng thì 410. Địa chỉ đã đăng cũ của X (đổi slug rồi đăng lại, chuyển trang,
  đổi slug trang cha — cả cây con — hay thôi đăng) nhận một chuyển hướng tự động; mỗi lần địa chỉ đổi, mọi chuyển
  hướng tự động của X được viết lại, nên chuỗi tự gộp (A → B rồi B → C thành A → C, B → C) và chuyển hướng tự động
  không nối nhau. Gỡ, lưu trữ, xoá đều là "thôi đăng" → 410 (một luật cho cả ba; gỡ cũng 410 vì địa chỉ không còn gì,
  và 410 gắn với mục nên đăng lại dưới slug mới biến nó thành 301). Khôi phục khỏi lưu trữ chỉ về nháp, địa chỉ vẫn
  không có gì đăng nên 410 GIỮ tới khi đăng lại (đăng lại cùng địa chỉ thì bỏ 410 ở đó; địa chỉ khác thì 410 thành
  301). Mục chưa từng đăng không có chuyển hướng.
- Tay thắng tự động: địa chỉ cũ đang có chuyển hướng tay thì máy chủ không ghi / không đè; đăng hay chuyển mục (kể cả
  trang con) vào địa chỉ có chuyển hướng tay thì 409 `content.path_has_redirect` (người quản trị xoá / sửa nó trước —
  bản đã đăng sẽ che chuyển hướng); địa chỉ có chuyển hướng TỰ ĐỘNG (của mục này hay mục khác) được dùng lại thì
  chuyển hướng đó bị xoá. Người quản trị xem / sửa / xoá chuyển hướng tự động như tay; sửa thì nó thành `manual`
  (bỏ `entry_id`, máy chủ không viết lại nữa); tạo chuyển hướng tay ở nguồn đang có chuyển hướng tự động thì thay nó.
  Chuyển hướng tự động chỉ trỏ tới địa chỉ đang đăng, nơi không có chuyển hướng tự động nào; chuyển hướng tay vẫn
  đặt được ở địa chỉ đang đăng (như trước, bản đã đăng che nó) nhưng khâu kiểm vòng thấy cả chuyển hướng tự động nên
  chặn vòng — và mục đó thôi đăng rồi đăng lại đúng địa chỉ cũ thì gặp 409 `content.path_has_redirect`. Chuỗi đi qua
  chuyển hướng tự động dài hơn chuỗi tay trỏ vào nó đúng một bước (không kiểm lại độ dài: có thể tới 6 bước).
  Mỗi chuyển hướng tự động tạo / đổi / xoá có event `content.redirect_*` như tay (người gọi là người đổi mục).
- Phạm vi chuyển hướng (`scope`): bài viết có địa chỉ `/<slug>` mà website đặt dưới tiền tố riêng (`/bai-viet`…), nên bài
  viết `/a` và trang `/a` là hai địa chỉ. Chuyển hướng tự động của bài viết ở phạm vi `post`, của trang ở phạm vi
  `site` (chung với chuyển hướng tay, luôn `site`); nguồn duy nhất theo (khách, ngôn ngữ, phạm vi);
  `RedirectService::lookup` và tool `find_redirect` nhận phạm vi. Đích dạng `/…` của chuyển hướng phạm vi
  `post` là địa chỉ bài viết (website ghép tiền tố như với nguồn); phạm vi không sửa được, chuyển hướng tay tạo mới luôn
  là `site` (chuyển hướng tay cho bài viết đặt bằng địa chỉ đầy đủ `/bai-viet/…`). Ghi chú cho C12 — thứ tự tra một địa
  chỉ: bản đang đăng trước; rồi chuyển hướng `site` ở đúng địa chỉ đầy đủ (chuyển hướng tay của người quản trị thắng);
  rồi, nếu địa chỉ nằm dưới tiền tố bài viết, chuyển hướng `post` của phần sau tiền tố (đích `/…` ghép lại tiền tố). Riêng 410 TỰ
  ĐỘNG ở phạm vi `site` (một trang cũ đã gỡ) xét sau cùng: bài viết dùng lại địa chỉ đó rồi đổi slug thì 301 của bài viết thắng.
  Migration lùi (`down`) bỏ các chuyển hướng phạm vi `post`.
- Kiểm vòng / chuỗi dài đi theo ĐỊA CHỈ ĐẦY ĐỦ qua cả hai phạm vi (`redirects_chain.rs`; chuyển hướng `post` tính kèm tiền tố bài
  viết của khách). Địa chỉ có cả hai chuyển hướng thì xét cả hai, dù `resolve` chỉ dùng một: website khác nhánh có thể chỉ thấy
  cái `post`, và xoá cái `site` không phải kiểm lại; đổi lại, vòng qua một chuyển hướng đang bị che cũng bị từ chối. Chuyển hướng tự động
  không cần kiểm: nó trỏ tới địa chỉ đang đăng (thắng mọi chuyển hướng) hoặc là 410. Giới hạn: đổi tiền tố sau đó
  không kiểm lại, và không thêm chặn lúc tra — vòng khi ấy cần một chuyển hướng `post` đã sửa tay cộng một chuyển hướng `site` ghi theo tiền
  tố mới; trình duyệt tự dừng. Đích là URL đầy đủ của chính website vẫn coi là ngoài site.
- Đăng bài: bản nháp (`content_entry`, luôn có) tách khỏi bản đã đăng (`content_published`, một dòng mỗi mục, chỉ có
  khi đang đăng); sửa nháp không đổi bản người đọc thấy, `has_unpublished_changes` bật cho tới khi đăng lại. `status`
  `draft` / `published` / `archived`: đăng (từ mọi trạng thái, kể cả lưu trữ), gỡ (chỉ từ `published`, về nháp), lưu
  trữ (từ nháp hay đã đăng, bỏ bản đã đăng), khôi phục khỏi lưu trữ (về nháp, không tự đăng). Bốn việc cần
  `content.publish` và `If-Match` (thiếu: 428), mỗi việc một event `content.entry_published` / `_unpublished` /
  `_archived` / `_unarchived` mang bản đã đăng trước và sau (slug cũ để website xoá cache). `published_at` là lần đăng
  đầu, giữ qua gỡ / đăng lại; không đặt tay (lịch đăng cũng không đặt nó: xem mục lịch đăng). Slug duy nhất riêng trong các bản đã đăng: nháp đổi
  slug chưa đăng lại thì slug cũ vẫn giữ chỗ (409 `content.slug_taken` khi mục khác đăng vào). Xoá mục đang đăng thì bỏ
  bản đã đăng cùng transaction, chỉ cần `content.delete`.
- Chuyên mục / thẻ và tác giả của bài không có bản nháp riêng: đổi là hiện ngay trên bản đã đăng. Chọn cách đơn giản
  nhất: PUT `…/entries/{id}/terms` và `…/authors` trên bài đang đăng cần thêm `content.publish` (bài nháp / lưu trữ chỉ
  cần `content.write`), kiểm trong transaction sau khi khoá dòng mục nên lệnh đăng đồng thời không lách được. Hai PUT
  này bắt buộc `If-Match` theo phiên bản (`ETag`) của mục và đổi phiên bản của mục (danh sách là một phần của mục):
  hai người cùng đặt danh sách không ghi đè nhau lặng lẽ; response trả `ETag` mới.
- Xoá mục đang đăng ghi thêm `content.entry_unpublished` (`after` rỗng) trước `content.entry_deleted`: bản đã đăng
  có thể mang slug khác bản nháp.
- Hồ sơ tác giả: tạo / sửa / xoá cần `content.manage` (như chuyên mục, đúng đặc tả), không phải `content.write` /
  `content.delete`: tên, ảnh của hồ sơ hiện ngay trên mọi bài đã đăng của tác giả, nên người chỉ viết bài không được
  đổi. Đặt tác giả cho một bài vẫn là `content.write` (bài đang đăng cần thêm `content.publish`). Không đòi
  `content.publish` theo việc tác giả có gắn bài đã đăng hay không: một quyền cố định dễ hiểu hơn và không phải khoá
  các bài khi sửa hồ sơ.
- Lọc chuyên mục gốc: `root=true` ở `GET /terms` và tool `list_terms` (không dùng `parent_id=null`: tham số query không
  có `null`). Chỉ chuyên mục, không gồm thẻ (thẻ cũng không có cha nhưng không nằm trong cây); đi cùng `parent_id` hay
  `kind=tag` là 422 thay vì danh sách rỗng khó hiểu. Theo phạm vi `content.read` như mọi danh sách: chuyên mục nằm dưới
  chuyên mục của nút trên (người gọi không xem được cha) không phải chuyên mục gốc; muốn đủ thì lấy `kind=category`.
  Chưa có index riêng: thẻ cũng có `parent_id` rỗng nên database lướt qua thẻ của khách (SQLite, 100.000 thẻ: khoảng
  40 ms). Khách có quá nhiều thẻ thì thêm index `(tenant_id, kind, parent_id, id)` bằng một migration.
- Đặt chuyên mục / thẻ của bài trả danh sách đọc trong chính transaction ghi, không đọc lại sau commit: người có
  `content.write` mà thiếu `content.read` không còn gặp lỗi sau khi đã ghi, và danh sách khớp `ETag` trả kèm.
- Tool MCP của `content` (`tools.rs`, `tools_links.rs`, `tools_authors.rs`): đọc (`list_entries`, `get_entry`,
  `get_entry_terms`, `get_entry_authors`, `list_authors`, `get_author`, cùng tool đọc chuyên mục / chuyển hướng) và ghi
  (`create_draft`, `update_entry`, `publish`, `unpublish`, `archive`, `unarchive`, `delete_entry`, `set_entry_terms`,
  `set_entry_authors`; hồ sơ tác giả: `create_author`, `update_author`, `delete_author`, cần `content.manage`). Mỗi tool một lần gọi
  service như REST, cùng permission (khai `.requires`, tool không hiện với người thiếu quyền), truyền `principal` vào
  service nên luật "bài đang đăng đổi chuyên mục / tác giả cần thêm `content.publish`" áp y như REST. Tool ghi bắt buộc
  `version` (như `If-Match`; `*` bỏ qua kiểm; thiếu hay rỗng là lỗi đầu vào); phiên bản cũ: `precondition_failed`. Hai
  tool đặt danh sách thay CẢ danh sách (mô tả tool dặn agent đọc trước bằng `get_entry_terms` / `get_entry_authors`)
  và trả kèm `version` mới của mục (REST trả trong `ETag`). Chưa có tool ghi chuyên mục, chuyển hướng: làm qua REST
  (`content.manage`).
- Số migration của `content` được chia trước theo lộ trình (m0003…m0014) nên không tăng theo thứ tự ghép: thứ tự chạy
  là thứ tự trong `migration::all()` (m0003 sau m0005, m0006, m0007 đã phát hành; m0004 sau m0003); việc sau thêm dòng
  ở cuối, không chèn giữa.
- Trang cha con (m0004, `tree.rs`): chỉ trang (`page`) có `parent_id`; cha là trang cùng khách, cùng ngôn ngữ; tối đa
  5 cấp; không vòng (`content.tree_cycle`). Tạo trang nhận `parent_id`; `POST …/entries/{id}/move` (`content.write`,
  `If-Match` bắt buộc; trang đang đăng cần thêm `content.publish`) đổi cha ngay cho cả bản nháp lẫn bản đã đăng — vị
  trí trong cây không có bản nháp. Danh sách lọc `parent_id` (index `(tenant_id, parent_id, id)`).
- Địa chỉ tính sẵn, hai bản, nhất quán với việc tách bản đã đăng: `content_entry.path` từ slug NHÁP các cấp (biên tập
  viên xem trước), `content_published.path` từ slug ĐÃ ĐĂNG các cấp — địa chỉ công khai, chỉ đổi khi đăng lại hay khi
  chuyển trang. Bài viết cũng có `path` = `/<slug>`; tiền tố cho bài viết (`/bai-viet`…) là cài đặt (mục "Quy ước địa chỉ công khai").
  Response chỉ trả `path` nháp; địa chỉ đã đăng có trong event (`published.path`) và bảng `content_published` (unique
  `(tenant_id, kind, locale, path)` cho `resolve` của C12); module khác đọc qua `content::api::PublishedEntry::path`.
- Slug vẫn duy nhất theo (khách, loại, ngôn ngữ) như trước, KHÔNG theo cha (đặc tả cũ cho trùng slug dưới hai cha
  khác nhau): đơn giản hơn, địa chỉ tự duy nhất nên chuyển trang / đổi slug không bao giờ đụng địa chỉ khác. Cần
  `/a/doi-ngu` và `/b/doi-ngu` cùng lúc thì việc sau đổi unique của slug sang unique của `path` (cần số migration mới).
- Trang đã đăng luôn có cha đã đăng: đăng trang con trước cha hay chuyển trang đang đăng vào dưới trang chưa đăng là
  409 `content.parent_not_published`; gỡ / lưu trữ trang còn trang con đang đăng là 409
  `content.page_has_published_children`; xoá trang còn trang con (mọi trạng thái) là 409 `content.page_has_children`
  (như chuyên mục) — không có xoá cả nhánh hay tự đưa con lên gốc.
- Đổi slug hay chuyển cha thì địa chỉ cả cây con tính lại trong cùng transaction; mục có địa chỉ nháp đổi thì đổi cả
  phiên bản (`ETag`) vì `path` là một phần của mục. Mọi việc đổi cây trang (tạo dưới cha, chuyển, đổi slug, đăng / gỡ
  / lưu trữ / xoá trang) chạy lần lượt qua một dòng khoá mỗi khách (`content_page_lock`), lấy trước khoá dòng mục.
- **Một lệnh đổi địa chỉ của tối đa 1000 trang con** (`tree::SUBTREE_MAX`) và viết lại tối đa 4000 chuyển hướng cũ của chúng
  (`redirects_auto::REWRITTEN_MAX`); hơn thì 409 `content.subtree_too_large`. Chỉ tính trang thật sự đổi địa chỉ: đổi slug nháp và
  chuyển trang tính mọi trang con, đăng lại chỉ tính trang con đang đăng, và chỉ khi địa chỉ đổi. Đọc không quá trần + 1 trang rồi
  từ chối trước khi ghi trang con nào. Mục không có trang con đổi theo thì không bị trần chuyển hướng. Lịch đăng gặp lỗi này thành `failed` kèm mã. Lý do: cả việc là một
  transaction giữ khoá cây (SQLite: kết nối ghi duy nhất). Đo (bản dựng debug, máy 4 nhân đang bận): trước đây 2000 trang con
  từng đổi địa chỉ vài lần mất 20 giây trên SQLite, quá 30 giây (503) trên PostgreSQL. Nay câu đọc gộp cả cây, 1000 trang con lần đầu:
  0,6 / 1,0 giây (đăng lại, SQLite / PostgreSQL), 1,5 / 2,5 giây (chuyển trang); gần trần chuyển hướng: 2,2 / 4,5 giây.
- Địa chỉ đã đăng đổi (đăng lại với slug mới — cả bài viết, hay chuyển trang) thì ghi event
  `content.published_paths_changed` (mỗi mục: địa chỉ cũ → mới, kể cả trang con) cùng transaction; chuyển trang ghi
  thêm `content.entry_moved`. Chuyển hướng tự động (C6) chạy trong `tree::record_path_changes` (xem mục chuyển
  hướng tự động).
- Phiên bản (`content_revision`, m0008, `revisions.rs`): chép tiêu đề, slug, tóm tắt, thân bài (không chép cha, chuyên
  mục / thẻ, tác giả, trạng thái — chúng không có bản nháp). Lưu cùng transaction với thay đổi khi tạo, đăng, gỡ, lưu
  trữ (không khi khôi phục khỏi lưu trữ: nội dung không đổi), khôi phục, khi hỏi (`POST …/revisions`, `content.write`,
  không cần `If-Match` vì không đổi mục), và khi sửa nếu bản gần nhất đã cũ từ 10 phút. Bản tự động chép trạng thái
  TRƯỚC lần sửa (trạng thái sau là bản nháp, luôn xem được; trạng thái trước sắp mất — một lần sửa hỏng vẫn hoàn tác
  được), trạng thái đã có bản thì không lưu trùng; tối đa một bản tự động mỗi 10 phút. Khôi phục (`content.write` +
  `If-Match`, không cần `content.publish`) đi đúng đường sửa mục: kiểm lại thân bài theo luật hiện tại, slug trùng 409,
  địa chỉ trang con đi theo; chỉ vào bản nháp, không tự đăng; lưu bản nháp đang bị ghi đè (nếu chưa có bản) rồi bản
  `restored` có `restored_from`. Xoá một bản: `DELETE …/revisions/{revision_id}` (`content.delete`), cho nội dung đã gỡ
  khỏi bài không được nằm lại trong lịch sử (kể cả bản đăng gần nhất); ghi event `content.revision_deleted` cùng
  transaction (hai lệnh xoá cùng lúc: một event), CHỈ có id, lý do và giờ lưu của bản — không tiêu đề, slug hay chữ nào,
  vì bản thường bị xoá do nội dung đó không được giữ, mà event thì `audit` giữ lại. Job dọn bản cũ và xoá cả bài không
  ghi event này (dọn: tự động theo cài đặt; xoá bài: đã có `content.entry_deleted`). Mỗi trường mới của bản nháp phải
  thêm cột vào `content_revision` trong migration của việc đó nếu muốn khôi phục được.
- Phiên bản giữ cả SEO nháp (`content_revision.seo`, m0018): JSON các trường SEO nháp lúc lưu, đọc cùng transaction
  với lệnh lưu (mục chưa đặt SEO thì SEO rỗng, không phải NULL). REST và MCP trả SEO của bản (`seo`, `null` với
  bản cũ); danh sách bản không trả. Bản lưu trước m0018 có `seo` NULL: khôi phục bản đó giữ nguyên SEO hiện tại (không biết SEO lúc đó).
  Dedupe "bản đã có đúng nội dung" so cả SEO; bản cũ NULL không tính là khớp (lưu thêm một bản có SEO). Sửa SEO riêng
  vẫn không tự lưu phiên bản (chỉ lưu khi có lệnh lưu / sửa / đăng như cũ).
- Khôi phục phiên bản là NGUYÊN KHỐI: chữ, SEO nháp, nhãn AI, các bản lưu và event ghi trong MỘT transaction
  (`EntryService::update_saving` với `Save::Restored`), mục đổi phiên bản đúng một lần; hỏng ở đâu thì mục còn nguyên.
  Kiểm và gắn ảnh chạy TRƯỚC transaction (`SeoService::prepare`; `files` ghi bằng transaction của nó, không gọi module
  khác khi đang giữ khoá), gỡ ảnh không dùng chạy SAU, kể cả khi hỏng (`SeoService::settle`); `PUT …/seo` dùng đúng ba
  phần này nên chỉ có một logic SEO. SEO bị lệnh khác đổi giữa lúc chuẩn bị và lúc ghi: 412. Hệ quả chấp nhận: bản trỏ
  tới ảnh đã bị xoá, hay ảnh mà người khôi phục không được xem (và ảnh đó không còn là ảnh hiện tại của bài), thì 422 và
  không khôi phục phần nào — như bản có thân bài không còn qua bộ kiểm; không tự bỏ ảnh để người dùng không mất ảnh mà
  không biết. Cần chữ của bản đó thì đọc bản (`GET`) rồi sửa bài. Khe còn lại (cả `PUT …/seo`): client ngắt kết nối
  đúng lúc sau khi gắn ảnh thì `settle` có thể không chạy — bài còn nguyên, dư một liên kết ảnh tới lần đối chiếu sau
  (sửa SEO, đăng, gỡ, lưu trữ, xoá).
- Phiên bản giữ nhãn AI của bản nháp (`content_revision.ai_label`, m0020; cùng căn cứ và luật của C15). Bản tự động
  trước một lần sửa mang nhãn TRƯỚC lần sửa. Khôi phục đưa nhãn về nhãn của bản, theo luật nhãn: nâng thì ai khôi phục
  được cũng nâng (bản AI viết lại thành `ai_generated`, phải có người đăng); hạ chỉ khi là một NGƯỜI có
  `content.publish` ở nút của mục — người khác vẫn khôi phục được nội dung nhưng nhãn cao hơn ở lại (thà thừa nhãn hơn
  chặn việc khôi phục); bên gọi không phải người (và mọi lệnh qua MCP) thì `ai_generated`. Đổi nhãn có event
  `content.entry_ai_label_changed`. Bản lưu trước m0020 có `ai_label` NULL: không biết nhãn lúc đó, giữ nhãn hiện tại
  (người khôi phục tự đặt lại nếu cần); không đoán nhãn cho bản cũ.
- Đọc chuyên mục con cho module khác (`content::api::Content::children_of_categories`; chốt 22/12/2026): chỉ trả chuyên mục con mà CÂY
  CON của nó (chính nó và mọi cấp dưới) có ít nhất một bài viết đang đăng website thấy được, ở ngôn ngữ đó. Chuyên mục làm sẵn cho bài
  nháp không lộ tên qua menu; chuyên mục cha chỉ có bài ở cấp dưới vẫn hiện, và trang công khai của nó liệt kê các bài đó (mục "Trang chuyên
  mục cha gồm cả cây con"). Đọc ngược từ các chuyên mục có bài lên cha (`terms_read.rs`): một truy vấn cho chuyên mục có bài (tối đa 10.000, theo index
  có sẵn), mỗi cấp cha một truy vấn (cây tối đa 5 cấp), một cho tên — tối đa 6, không tăng theo số cha hay số chuyên mục. Giới hạn mỗi
  cha (1–50) tính sau khi lọc.
- Dọn phiên bản: giữ `APP_CONTENT_REVISIONS_KEEP` (10–1000, mặc định 50) bản mới nhất mỗi bài, cài đặt theo khách
  `content.revisions_keep` thắng, cộng bản `published` mới nhất. Không quét xuyên khách: số bản của một bài chạm mỗi
  bội số của 10 (từ 20) thì xếp job `content.prune_revisions` của chính khách đó, cùng transaction (một job chờ mỗi
  bài, khoá `prune_revisions:<id>`; bài có thể vượt mức giữ tối đa 10 bản trước khi được dọn), nên job đọc được cài đặt của khách mà không cần mở khách khác (`TenantDirectory` chưa ổn
  định). Job xoá theo lô 200, chạy lại vô hại. Hạ cài đặt thì bài được dọn ở lần lưu kế tiếp của nó. `JobQueue` dựng
  bằng `JobQueue::new("content")` (cùng kết quả `StartContext::kernel`) để khỏi đổi hàm dựng `EntryService`. Lịch đăng
  (C10) không trỏ tới phiên bản nào (xem mục lịch đăng) nên `prune_entry` không cần luật giữ thêm.
- Lịch đăng / gỡ (`content_schedule`, m0009, `schedules.rs`, `schedules_http.rs`): hẹn `publish` hay `unpublish` một
  mục lúc `run_at` (UTC; từ một giờ trước — nghĩa là "chạy ngay khi có thể", đồng hồ máy người dùng lệch — tới một
  năm sau). Tạo / huỷ cần `content.publish` (tạo cần `If-Match` như đăng tay; huỷ không cần vì không ghi đè gì, lịch đã
  chạy / huỷ thì 409 `content.schedule_not_pending`); xem cần `content.read` như phiên bản. Mỗi mục tối đa một lịch
  đăng và một lịch gỡ đang chờ (`content.schedule_exists`); lịch gỡ cần mục đang đăng hay một lịch đăng chạy trước
  nó. Tool MCP `list_schedules`, `schedule_entry`, `cancel_schedule` gọi cùng service. Event `content.schedule_created`
  / `_canceled` / `_failed`; lịch chạy xong thì event là của chính việc đăng / gỡ.
- Đến giờ: job `content.run_schedule` của CHÍNH khách đó, xếp cùng transaction với việc tạo lịch (`run_at` = giờ hẹn,
  khoá `schedule:<id>`, tối đa 5 lượt), gọi đúng `EntryService::change_status_in` của đăng tay (cùng event, chuyển hướng
  tự động, phiên bản) — không có logic đăng thứ hai. Job chạy MỌI lịch đến hạn của mục theo thứ tự giờ hẹn (lịch đăng và
  gỡ cùng trễ vẫn đăng rồi gỡ, job nào tới trước cũng vậy); trong một transaction ghi: khoá (cây trang →) dòng mục →
  dòng lịch, kiểm lịch còn `pending`, chạy, đánh `done`. Chạy hai lần / lịch đã huỷ / mục đã xoá: bỏ qua. Thứ tự khoá
  mục → lịch dùng chung cho mọi đường ghi lịch (tạo, huỷ, job, đăng tay, xoá tài khoản) nên không kẹt nhau trên
  PostgreSQL.
- Lịch đăng GHIM phiên bản của mục lúc hẹn (`entry_version` = `updated_at`, kể cả khi `If-Match: *`): người có
  `content.publish` duyệt đúng bản nháp đó. Mục đổi sau khi hẹn (sửa nháp, đổi chuyên mục / tác giả, chuyển trang…)
  thì đến giờ KHÔNG đăng, lịch `failed` với `content.schedule_entry_changed` — người chỉ có `content.write` không đưa
  được nội dung chưa duyệt lên website bằng cách sửa bài đã hẹn. Ghim phiên bản của MỤC, không trỏ tới phiên bản đã lưu
  (`content_revision`): bản được đăng là bản nháp đang nằm trong `content_entry`, mà nó đổi là lịch hỏng, nên job dọn
  phiên bản không ảnh hưởng gì. Lịch gỡ không ghim (gỡ không đưa nội dung nào lên). Lịch GỠ chạy xong đổi phiên bản mà không đổi
  nội dung, nên lịch đăng còn chờ đang ghim đúng phiên bản trước đó được ghim sang phiên bản mới: hẹn "gỡ rồi đăng lại" chạy được.
  Lưu mà không trường nào đổi thì không ghi gì (không phiên bản mới, không event), nên cũng không làm hỏng lịch.
- Job chạy như người hẹn, với quyền họ CÒN giữ lúc chạy (`schedules_run.rs`): lịch giữ `PrincipalSnapshot` của họ ở cột
  `requested_by` (xoá khi lịch thôi chờ); trước transaction, job gọi `PrincipalSnapshot::recheck` với
  `Rights::Standing`, hỏi còn `content.publish` hay `content.publish_own` không, rồi trong transaction kiểm đúng nút tổ chức của mục như lệnh tay. Không đạt thì
  không đăng / gỡ, lịch `failed`, `error_code` là mã của core: `permission_revoked` (mất quyền đăng, kể cả chỉ mất ở
  nút của mục), `actor_revoked` (tài khoản bị khoá / xoá), `credential_revoked` (API key / OAuth bị thu hồi); có lại quyền
  cũng phải hẹn lại. `Standing` chứ không `Acting`: người hẹn đăng xuất, đổi mật khẩu, hay lịch chạy ngoài khung giờ làm
  việc của họ thì bài vẫn lên — hẹn giờ là để không phải ngồi đó; nghi tài khoản bị chiếm thì khoá tài khoản hay huỷ lịch
  (`GET /schedules?status=pending`), chỉ đăng xuất là chưa đủ. Quyền bị rút đúng khoảnh khắc giữa lần kiểm và lúc ghi
  (vài mili giây) thì lịch vẫn chạy, như một lệnh tay đang chạy dở. Lối vào tạm (hỗ trợ, uỷ quyền, nhân sự nền tảng, "xem
  như") không hẹn được (403 `content.schedule_not_allowed`); xoá tài khoản thì lịch còn chờ của họ, cả lịch GỠ, thành `failed` ngay
  (`content.schedule_owner_deleted`), kèm event `content.schedule_failed` và tin báo người đăng bài như mọi lịch hỏng, và mọi lịch bỏ `created_by`. Lịch gỡ không tự chạy thay người đã xoá: cùng luật với
  người mất quyền, và người bị cho nghỉ có thể đã hẹn gỡ cả website. Báo ngay lúc xoá chứ không đợi tới giờ hẹn, để còn kịp hẹn lại; im lặng thì bài hết hạn nằm lại mãi (tới 28/12/2026 lịch bị
  huỷ mà không ai được báo). Module đang tắt thì không có event, tin báo gửi khi module bật lại. Hẹn tối đa một năm: xa hơn nhiều khả năng là gõ nhầm.
- `published_at`: đăng theo lịch y như đăng tay — lần đăng đầu thì là giờ chạy THẬT (không phải giờ hẹn; job có thể trễ
  vài chục giây hay lâu hơn khi máy chủ dừng), đã từng đăng thì giữ ngày đăng đầu. Không có đặt `published_at` tay.
- Việc tay thắng lịch, cùng transaction của việc tay: đăng tay huỷ lịch đăng còn chờ (đã đăng sớm hơn; lịch gỡ ở lại),
  gỡ / lưu trữ tay huỷ mọi lịch còn chờ (`error_code` `content.schedule_superseded`), xoá mục xoá lịch. Khôi phục khỏi
  lưu trữ không đụng lịch.
- Lỗi lúc chạy: lỗi 4xx (trừ 429) của đường đăng / gỡ (`content.path_has_redirect`, `content.slug_taken`,
  `content.parent_not_published`, `content.not_published`, `content.page_has_published_children`…) ghi `code` vào
  `error_code` của lịch (`failed`), không thử lại; lỗi khác (database) để job thử lại, lượt thứ 5 vẫn hỏng thì lịch
  `failed` với `content.schedule_run_failed` (job vào dead-letter cho người vận hành). Mã lưu trong lịch có ở
  `ERRORS.md` và `locales/vi.json`. Ngoại lệ do thứ tự giữa hai mục: gặp `content.parent_not_published` mà trang cha
  còn lịch đăng đến hạn, hay `content.page_has_published_children` mà trang con còn lịch gỡ đến hạn, thì job thử lại
  (trang cha / con hẹn cùng giờ không hỏng vì job nào tới trước; hỏi khi còn giữ khoá cây, để lịch kia không vừa xong giữa lúc lỗi
  và lúc hỏi). Đổi slug / chuyển trang cha đổi phiên bản của trang
  con (địa chỉ nháp đổi theo), nên lịch đăng của trang con cũng thành `content.schedule_entry_changed`. Lượt cuối bị cắt (quá giờ,
  worker chết) cũng vậy: core gọi `JobHandler::gave_up`, nơi lịch được đánh `failed`. Lịch hẹn từ trước khi có C13b mà
  bài có ảnh chưa công khai thì đến giờ thành `failed` với `content.image_not_public`.
- **Lịch không kẹt `pending`:** core gọi `gave_up` tối đa một lần, và không gọi nếu tiến trình chết đúng lúc đó hay database hỏng.
  Nên mỗi lịch xếp sẵn hai job cùng transaction: job đúng giờ, và job dự phòng một giờ sau (khoá `schedule:<id>:again`, cũng 5 lượt)
  chạy đúng việc của job đầu nếu lịch còn `pending`, không thì thôi. Hai job, hai máy cùng chạy vô hại (khoá mục → lịch). Chọn cách
  này thay vì quét định kỳ: job quét là của cả database, không có `TenantContext` nên không chạy được lịch, không ghi được event cho
  khách bằng API ổn định của core; và không cần index mới. Còn lại: cả hai job cùng chết đúng khe đó, hay người vận hành xoá job khỏi
  hàng đợi — người dùng huỷ lịch rồi hẹn lại. Lịch tạo trước bản này không có job dự phòng.
- **Lịch đăng trễ quá 24 giờ thì không đăng** (`failed`, `content.schedule_missed`, event như mọi lịch hỏng), dù vì máy chủ dừng, gói của khách
  đang chỉ đọc hay module bị tắt: bài bỗng lên website nhiều ngày sau giờ hẹn là điều không ai còn chờ; trong ngày thì vẫn đăng để sự cố
  ban đêm không làm mất bài. Lịch GỠ thì trễ mấy cũng chạy: để nội dung hết hạn nằm lại còn tệ hơn.
  Hẹn "gỡ rồi đăng lại" mà vế gỡ cũng trễ qua giờ đăng: vế đăng vẫn chạy dù quá 24 giờ, vì lúc đó bài đang trên website và người hẹn muốn nó còn.
- Hạ m0009 (`down`) bỏ bảng lịch; job `content.run_schedule` còn chờ trong `content_jobs` sẽ hỏng rồi vào dead-letter
  (không có gì để đăng): chấp nhận được, người vận hành xoá nếu cần.
- Không gửi lên core: "lịch đăng bài" là khái niệm của CMS (đăng / gỡ bài), phần chung (chạy việc đúng giờ) core đã có
  (`EnqueueOptions::run_at`). Test "đến giờ" vặn đồng hồ của test (`TestClock::advance`) rồi chạy hàng đợi thật; không dùng
  `TestClock::set` ở test có sửa bài: đồng hồ đứng yên thì hai lần sửa cho cùng một phiên bản (`updated_at`).
- Xoá bài xoá mọi phiên bản cùng transaction; xoá tài khoản bỏ `created_by` của phiên bản (như mục), kể cả khi module
  tắt. Phiên bản chỉ giữ ID người lưu, không thêm dữ liệu cá nhân, nên không có bản xuất riêng; khai retention
  `content.revisions`.
- `content::api::Content::published_entries(tenant, ids)`: cho module khác (menus) lấy tiêu đề / slug / locale / loại
  của BẢN ĐÃ ĐĂNG theo danh sách id, hai truy vấn mỗi 500 id; nháp, lưu trữ, đã xoá, khách khác bị bỏ.
- Bản dịch (m0010, `translations.rs`): mỗi bản dịch là một mục riêng (slug, trạng thái, đăng riêng), nối bằng
  `content_entry.translation_group_id`; mỗi nhóm tối đa một mục mỗi ngôn ngữ — unique `(tenant_id,
  translation_group_id, locale)` quyết khi hai request cùng lúc (409 `content.translation_exists`, kể cả ngôn ngữ của
  chính mục gốc). Mục mới có nhóm riêng (UUIDv7 mới); mục có trước m0010 lấy nhóm = id của nó. Nhóm chỉ là giá trị
  chung, không có bảng nhóm: xoá một bản hay gỡ một bản khỏi nhóm không đụng các bản còn lại.
- `POST …/entries/{id}/translations` (`content.write`) tạo bản NHÁP ở ngôn ngữ đã bật (`content.locale_not_allowed`),
  chép tiêu đề / tóm tắt / thân bài (gửi kèm thì thay), slug theo luật tạo mục (không gửi: từ tiêu đề, trùng thêm
  `-2`…; gửi mà trùng: 409). Tạo bản dịch không đổi mục gốc nên không cần `content.publish` hay `If-Match`. `GET
  …/translations` (`content.read`) liệt kê cả nhóm (gồm chính mục, mọi trạng thái), keyset theo id. `POST
  …/translations/detach` (`content.write`, `If-Match` bắt buộc; mục đang đăng cần thêm `content.publish` như đổi
  chuyên mục / tác giả, vì liên kết ngôn ngữ trên website đổi ngay) đưa mục sang nhóm mới của riêng nó, đổi phiên bản,
  event `content.translation_detached`; mục vốn đứng một mình thì trả nguyên. Chưa có lệnh nối hai mục có sẵn vào một
  nhóm: dịch từ mục gốc. Tool MCP `create_translation`, `list_translations`, `detach_translation` cùng permission.
- Trang con: bản dịch nằm dưới bản dịch cùng ngôn ngữ của trang cha (tự đặt cha, như đặc tả cũ); cha chưa có bản dịch
  ở ngôn ngữ đó thì 409 `content.parent_not_translated` — dịch từ trên xuống. Sau khi tạo, cây mỗi ngôn ngữ độc lập
  (chuyển / gỡ khỏi nhóm không kéo bản khác theo). Đăng theo luật cây trang: bản dịch của cha chưa đăng thì
  `content.parent_not_published`. Tạo bản dịch khoá cây (trang) rồi dòng mục gốc, nên luôn vào đúng nhóm hiện tại của
  mục gốc khi chạy cùng lúc với lệnh gỡ.
- Không rơi về ngôn ngữ khác (bài và trang): đọc một ngôn ngữ mà nhóm không có bản ĐÃ ĐĂNG thì là không có — C12 trả
  404 cho địa chỉ đó, không hiện bản ngôn ngữ khác; `hreflang` / nút đổi ngôn ngữ chỉ liệt kê bản đã đăng của nhóm.
  `content::api::PublishedEntry` có thêm `translation_group_id` (đọc từ bản nháp: nhóm không có bản nháp riêng). Event
  mục (`EntrySnapshot`) mang `translation_group_id`.
- SEO và ảnh đại diện (m0011, `seo.rs`, `seo_http.rs`): bảng riêng `content_seo`, tối đa hai dòng mỗi mục — bản nháp
  và bản đã đăng (chép từ nháp lúc đăng trong transaction của lệnh đăng; gỡ / lưu trữ / xoá bỏ bản đã đăng). Bảng
  riêng thay vì thêm cột: SEO đọc / ghi qua `GET` / `PUT …/entries/{id}/seo` riêng, không đụng các bảng mà việc song
  song đang sửa. `PUT` thay CẢ SEO nháp, cần `content.write` + `If-Match` của mục, đổi phiên bản của mục, mục đang đăng
  bật `has_unpublished_changes` (không cần `content.publish`: chỉ sửa nháp). Tool MCP `get_entry_seo` /
  `set_entry_seo`, cùng service và permission.
- Giới hạn: `meta_title` ≤ 300 ký tự, `meta_description` ≤ 1000 (như đặc tả cũ), bỏ khoảng trắng đầu cuối, chặn ký tự
  điều khiển (cả xuống dòng, U+2028 / U+2029) và ký tự vô hình (cùng danh sách với đích chuyển hướng). `canonical_url` dùng đúng
  `redirects_check::check_target` (một bộ kiểm cho mọi URL người dùng đưa vào rồi hiển thị); rỗng là địa chỉ của chính
  mục.
- Ảnh (`og_file_id`, `featured_file_id`) là ID file của module `files` (core), dùng `autoxide_files::api::{Files,
  Attachments}` (crate `autoxide-files` ghim cùng mốc với các dòng `autoxide*` khác). `api` này là API ổn định của core từ v0.2.0. Đặt ảnh MỚI thì kiểm bằng `Files::find` với chính người gọi (có,
  cùng khách, được xem theo luật `files`), chỉ nhận PNG / JPEG / GIF / WebP / AVIF (không SVG); người thiếu mọi quyền
  `files` nhận 403 của `files`. Ảnh đang có trong bản nháp không kiểm lại (người viết khác vẫn sửa chữ).
- Liên kết file: khoá riêng `content.entry_seo:<id mục>` (đối chiếu gỡ MỌI file gắn vào khoá này mà SEO không dùng;
  tính năng khác gắn file vào bài dùng loại khác). Gắn TRƯỚC khi ghi và gắn lại sau khi ghi xong; gỡ file bản nháp lẫn
  bản đã đăng không còn dùng — ngay sau lệnh sửa và khi nhận event đăng / gỡ / lưu trữ / xoá / sửa SEO của chính module
  (người gỡ ghi theo `Actor` của event, không quyền; event hệ thống ghi id rỗng). Đối chiếu đọc liên kết trước, dòng SEO
  sau, gỡ từng file. Còn khe hẹp: lần đối chiếu đọc dòng SEO đúng trước khi một lệnh sửa khác ghi, rồi gỡ đúng sau lần
  gắn lại của lệnh đó — ảnh vẫn hiện, chỉ mất "được bài giữ" khi người tải lên bị xoá tài khoản. Handler hỏng quá số lần
  gửi lại thì liên kết thừa ở lại (chạy lại tay); file trong thùng rác không hiện trong `list` nên không được gỡ.
- SEO của chuyên mục / thẻ (m0026, `terms_seo.rs`, `terms_seo_http.rs`): bảng riêng `content_term_seo`, tối đa một dòng mỗi (term, ngôn
  ngữ), không nằm trong `content_term_text` vì lệnh sửa chữ ghi lại cả các dòng đó. `GET /terms/{id}/seo` trả mọi ngôn ngữ term có;
  `PUT /terms/{id}/seo/{locale}` thay cả SEO của MỘT ngôn ngữ mà term có tên. Khác SEO của bài:
  - Không có bản nháp (chuyên mục / thẻ hiện ngay): cần `content.manage` + `If-Match` của term, đổi phiên bản của term; ảnh chưa công
    khai vẫn đặt được, địa chỉ là `null` tới khi công khai (như banner). Agent sửa SEO thì chữ của ngôn ngữ đó thành `ai_generated`
    (một nhãn cho cả tên, mô tả và SEO của ngôn ngữ).
  - Không có ảnh đại diện (chỉ ảnh chia sẻ). `canonical_url` trỏ chính trang của nó đi theo khi slug đổi, như của bài
    (`canonical::follow_term`). Sitemap chưa có trang chuyên mục / thẻ; khi thêm thì phải bỏ term có `noindex` ở ngôn ngữ đó.
  - Bỏ ngôn ngữ hay xoá term thì bỏ SEO cùng transaction; ảnh gắn vào khoá `content.term_seo:<id term>` (chung mọi ngôn ngữ), gỡ sau
    lệnh sửa và khi nhận event của term. Kiểm / gắn / gỡ ảnh dùng chung với banner ở `record_images.rs`.
- Endpoint công khai (C12a, `public.rs`, `public_load.rs`, `public_http.rs`, dưới `/api/v1/content/public/…`, không
  cần đăng nhập; khách xác định như mọi route công khai của core — tên miền đã xác minh hay header `Autoxide-Tenant`).
  Địa chỉ trả ra theo mục "Quy ước địa chỉ công khai".
- `GET /public/resolve?locale=&path=`: chỉ đọc bản đã đăng, không rơi về ngôn ngữ khác. Địa chỉ chuẩn hoá như nguồn
  chuyển hướng (`normalize_path`; sai dạng hay quá 2048 byte: 400 `content.public_path_invalid`); ngôn ngữ sai dạng
  400 `content.public_locale_invalid`, chưa bật 400 `content.locale_not_allowed`. Thứ tự tra: trang ở đúng địa chỉ,
  rồi bài viết ở phần sau tiền tố (trùng địa chỉ — không tiền tố, hay trang có từ trước khi đặt tiền tố — thì TRANG thắng,
  như chuyển hướng `site` thắng `post`), rồi chuyên mục, thẻ, rồi chuyển hướng `site`, rồi chuyển hướng của phần sau tiền tố (đích `/…` ghép tiền tố), rồi tiền tố cũ.
  Chuyển hướng trả 200 JSON (`result: redirect`, mã + đích ASCII), không trả 3xx thật: website gọi API bằng `fetch`,
  3xx sẽ bị tự đi theo; chỉ một bước (website tra tiếp đích). Chuyển hướng 410 hay không có gì: lỗi 410
  `content.public_gone` / 404 `content.public_not_found`. Đích và mọi chữ là văn bản thường: website phải thoát HTML
  khi đưa vào trang (OpenAPI ghi rõ). Chưa chuẩn hoá Unicode NFC (chưa có thư viện; địa chỉ của bài là slug ASCII).
- Bản đã đăng trả: tiêu đề, slug, địa chỉ, tóm tắt, thân, số chữ, `published_at`, `updated_at`, chuyên mục / thẻ (tên
  ở ngôn ngữ của bài; term không có tên ở đó bị bỏ), tác giả (id, tên, slug, giới thiệu, ID ảnh — không `user_id`),
  SEO bản đã đăng (ID ảnh, chưa có URL ảnh), bản dịch ĐÃ ĐĂNG khác cùng nhóm ở ngôn ngữ còn bật (ngôn ngữ + địa chỉ,
  không gồm chính nó). Không trả người tạo, trạng thái, phiên bản, nháp.
- `GET /public/entries`: `locale` bắt buộc, `kind` mặc định `post` (một index đủ cho lọc + sắp), lọc `term` / `author`
  theo ID (cùng lúc là AND); keyset theo (`published_at`, id), mới đăng trước; index m0016 `content_published_list_idx`
  `(tenant_id, locale, kind, published_at, entry_id)`; lọc term / tác giả là `EXISTS` tương quan (không `IN`:
  SQLite dựng cả kết quả câu con mỗi trang) trên unique `(tenant_id, entry_id, …)` của bảng nối; riêng chuyên mục
  có con thì `IN` (mục "Trang chuyên mục cha gồm cả cây con").
  Không thân bài. Phần kèm (term, tên term, tác giả, hồ sơ, ảnh đại diện) nạp theo lô: 6 câu SQL mỗi trang dù 2 hay 20
  bài (test đo). Trang chuyên mục / thẻ `GET /public/terms/{kind}/{slug}` (chuyên mục: bài của cả cây
  con) và trang tác giả `GET /public/authors/{slug}` chỉ hiện khi có bài viết ĐANG ĐĂNG ở ngôn ngữ đó mang term /
  của tác giả — term làm sẵn cho bài nháp, hồ sơ người chỉ có nháp không lộ; slug không có và "chưa có bài đăng" trả
  404 như nhau với cùng số câu SQL (không đếm truy vấn mà đoán được); trả thông tin công khai + một trang bài cùng
  keyset.
- Cache: thành công `PublicCache::revalidate` (như `menus`): CDN giữ theo `AUTOXIDE_HTTP_PUBLIC_CACHE_SECONDS`, trình
  duyệt hỏi lại, ETag yếu từ thân (304). 404 / 410 cũng `revalidate` (CDN giữ ngắn cùng chính sách, có `Vary:
  Accept-Language` vì thông báo lỗi theo ngôn ngữ; không ETag); 400 / 422 / 500 không cache. Bài mới đăng hay vừa gỡ
  hiện đúng sau tối đa một thời hạn cache CDN cộng `stale-while-revalidate` (300 giây, của core: CDN còn trả bản cũ
  cho request đầu tiên sau hạn trong lúc hỏi lại).
- Ngôn ngữ ở endpoint công khai phải đúng dạng của `content` (`vi`, `en-US`; `VI` là 400), khác `menus` (nhận mọi kiểu hoa thường).
- Sitemap và feed (C12b, `site.rs`, `sitemap.rs`, `feed.rs`, `site_http.rs`, `xml.rs`): `GET /public/sitemap.xml`
  và `GET /public/feed.xml`, công khai như C12a. Chuẩn sitemap và Atom đòi URL TUYỆT ĐỐI, nên thêm cài đặt theo khách
  `content.site_url` (`APP_CONTENT_SITE_URL` là giá trị chung, không mặc định; `http(s)://`, host chữ thường, cổng /
  đường dẫn tuỳ chọn, không query, tối đa 200 ký tự; chưa đặt thì hai endpoint trả 404
  `content.public_site_url_missing`). URL = `site_url` + `href` theo
  mục "Quy ước địa chỉ công khai" (`site::UrlBuilder`). Website chuyển `/sitemap.xml`, `/feed.xml` của nó (kèm nguyên query) tới hai endpoint: link tệp
  con của sitemap index và link `self` / `id` của feed là `site_url` + `/sitemap.xml?…` / `/feed.xml?…`.
- Sitemap: mọi trang + bài viết đang đăng ở các ngôn ngữ còn bật (`?locale=` để lấy một ngôn ngữ), BỎ mục có SEO
  `noindex` (bản đã đăng) — cả ở `loc` lẫn hreflang. Mỗi mục `loc`, `lastmod` (`updated_at` của bản đã đăng, UTC tới
  giây), và khi nhóm bản dịch có từ hai bản đã đăng: `xhtml:link rel="alternate" hreflang` cho mọi bản (gồm chính nó,
  như Google yêu cầu; ngôn ngữ đã tắt bị bỏ). URL dài quá 2047 byte bị bỏ (chuẩn: dưới 2048). Chia tệp: mỗi tệp tối đa
  `min(10 000, 50 MB / ((số ngôn ngữ + 1) × 2167 byte))` mục (2 ngôn ngữ: 7 691; 50 ngôn ngữ: 452) — dưới trần 50 000
  URL và 50 MB cả khi mọi URL dài tối đa và có bản dịch ở mọi ngôn ngữ. Gốc (không `after` / `to`; lọc `kind` /
  `locale` nếu có) vừa một tệp thì trả thẳng `urlset` (đọc tới `per_file + 1` dòng, không `ORDER BY` để `LIMIT` dừng
  sớm, sắp trong bộ nhớ); nhiều hơn thì `sitemapindex`: mỗi (ngôn ngữ, loại) chia thành các khoảng keyset theo id mục
  `(after, to]` (`?locale=&kind=&after=&to=`; khối đầu mang `after` = UUID rỗng để link nào cũng là tệp con, không
  bao giờ lồng index), tệp cuối không có `to`. Index chia khối ở NỬA `per_file`, tệp con đọc tới đủ `per_file`: index
  (qua CDN) và tệp con được tải ở hai lúc khác nhau, nửa còn lại chừa chỗ cho bài đăng trong lúc đó — bài mới (id lớn
  nhất, vào tệp cuối) và nháp cũ được đăng (`entry_id` là id bản nháp, rơi vào khoảng của một tệp giữa). Chỉ khi hơn
  nửa tệp bài được đăng vào cùng một khoảng trước khi index dựng lại (tối đa một thời hạn cache CDN) thì phần vượt mới
  vắng mặt tới lần dựng sau. Index không có `lastmod` (tuỳ chọn trong chuẩn) để đọc biên chỉ đi trong index m0017
  `content_published_sitemap_idx (tenant_id, locale, kind, entry_id)`; số câu = 1 + tổng số lần đọc khối của mọi
  (ngôn ngữ, loại) (≈ số tệp, ít nhất 2 × số ngôn ngữ) — theo số TỆP, không theo số mục (test đo). Một tệp: 3 câu
  (mục, nhóm bản dịch, bản dịch đã đăng; `noindex` là `NOT EXISTS` tương quan trên unique `(tenant_id, entry_id,
  stage)` của `content_seo`, và index `(tenant_id, stage, noindex, entry_id)` m0025: thiếu nó PostgreSQL duyệt mọi dòng SEO cho
  mỗi khối, 200 000 mục mất 3,5 giây thay vì 0,1). Tham số query lạ là 422 (không cho `?x=…` né cache CDN để bắt server dựng lại index).
- Sitemap có cả trang chuyên mục / thẻ (`sitemap_terms.rs`, `kind=category|tag`): đúng những trang website mở được (có tên và
  có bài viết đang đăng ở ngôn ngữ đó, chuyên mục tính cả cây con, theo nút của website). Bỏ trang có `noindex` hay canonical
  trỏ nơi khác, theo TỪNG ngôn ngữ. Không có `lastmod`: trang đổi khi có bài mới mà `updated_at` của term thì không, ngày sai
  tệ hơn không có. Vừa một tệp thì nằm chung với bài; quá thì mỗi (ngôn ngữ, loại) là tệp con riêng theo khoảng id. Số câu
  theo số ngôn ngữ và độ sâu cây, không theo số chuyên mục / thẻ.
- Giới hạn đã biết của quy ước URL: ngôn ngữ mặc định không có tiền tố, nên trang `vi` cấp một có slug trùng mã một
  ngôn ngữ đang bật (`/en/…`) cho cùng URL với nội dung ngôn ngữ đó — chưa chặn, người quản trị tránh slug như vậy.
  `content.site_url` chỉ bỏ MỘT `/` cuối (`https://example.com//` bị từ chối). Endpoint công khai (C12a lẫn C12b)
  không có `Vary: Autoxide-Tenant`: nhiều khách chung một tên miền API sau CDN mà phân biệt bằng header thì CDN có thể
  trả nhầm — dùng tên miền riêng cho mỗi khách (cách xác định khách khuyên dùng).
- Feed: Atom (RFC 4287), không RSS 2.0 — Atom ghi rõ `type="text"` (chữ thuần, trình đọc không hiểu thành HTML), còn
  `<description>` của RSS 2.0 theo thói quen là HTML đã thoát nên tiêu đề có `<script>` thành thẻ thật ở nhiều trình
  đọc; Atom bắt buộc `id` / `updated` ổn định. N bài viết đã đăng mới nhất ở một ngôn ngữ (`locale` bắt buộc), qua
  đúng `PublicService::list` của `/public/entries` (cùng luật, 6 câu SQL); lọc `term` / `author` theo ID. N = cài đặt
  `content.feed_size` (`APP_CONTENT_FEED_SIZE`, 1–100, mặc định 20). Tên feed và tác giả mức feed = `content.site_name`
  (`APP_CONTENT_SITE_NAME`, chữ thuần 1–100 ký tự; không đặt: host của `site_url`) — Atom đòi tác giả ở feed khi bài
  không có. Mỗi `entry`: `id` = `urn:uuid:<id bài>` (không đổi khi đổi slug), tiêu đề, link, `published` (lần đăng
  đầu), `updated`, tác giả, chuyên mục / thẻ (`term` = slug, `label` = tên), `summary` = tóm tắt (bỏ khi rỗng); KHÔNG
  có thân bài. Feed giữ cả bài `noindex` (`noindex` là cho máy tìm kiếm). Feed rỗng có `updated` 1970 (cố định để ETag
  không đổi).
- An toàn XML: mọi chữ (tiêu đề, tóm tắt, tên tác giả / chuyên mục / website, URL) qua MỘT bộ thoát tự viết
  (`xml::push_escaped`, vài chục dòng, không thêm thư viện): `& < > " '` thành thực thể (dùng được cả trong thuộc
  tính), tab / xuống dòng / về đầu dòng thành `&#9;` / `&#10;` / `&#13;`, BỎ ký tự không hợp lệ trong XML 1.0
  (U+0000–U+001F trừ ba ký tự trên, U+FFFE, U+FFFF); không dùng CDATA. Test dữ liệu độc: `]]>`, `<script>`, `&amp;`,
  nháy, U+0001, U+FFFE qua API; U+0000 chỉ ở test đơn vị (PostgreSQL không lưu được U+0000 trong `text`).
- Cache: như C12a (`PublicCache::revalidate`, 404 cache ngắn, 400 / 422 không cache); ETag yếu SHA-256 của thân tự
  tính ở handler vì lớp cache của core chỉ tự tính cho thân tới 4 MiB. Kiểu nội dung `application/xml; charset=utf-8`
  và `application/atom+xml; charset=utf-8`, trả bằng `http::Download` (ổn định) ở chế độ `inline`.
- Ảnh công khai (C13b, `images.rs`): module chỉ giữ ID file, không lưu địa chỉ và không tự làm đường phục vụ file.
  - Endpoint công khai trả địa chỉ cạnh ID (`og_image_url`, `featured_image_url`, `body_images` cho ảnh trong thân bài,
    `photo_url` của tác giả, `image_url` của banner), hỏi `Files::public_files` mỗi lần đọc, tối đa hai câu cho cả trang (mỗi lần
    tối đa 200 ID). File thôi công khai / vào thùng rác / bị cách ly thì địa chỉ thành `null` ngay (CDN: tối đa một thời hạn
    cache), ID vẫn trả. Địa chỉ tuyệt đối khi máy chủ có `AUTOXIDE_HTTP_PUBLIC_URL`, không thì tương đối với API.
  - ĐĂNG (tay, MCP, theo lịch; cả đăng lại) đòi mọi ảnh của bản nháp — thân bài, chia sẻ, đại diện — đang công khai, không
    thì 409 `content.image_not_public` nêu ID các ảnh. Chọn chặn thay vì tự công khai file: công khai một file là chia sẻ
    không hạn, quyền riêng của `files` (`files.share_permanent`) mà người đăng bài có thể không có. Người đăng KHÔNG cần
    quyền trên file. Hỏi `files` trước transaction, so lại trong transaction (ảnh vừa đổi: 412), và chỉ báo lỗi ảnh sau khi
    đã kiểm quyền trên mục. Hỏi bằng `public_now` (từ core 0.9.0) nên không trễ
    theo bản sao đọc: vừa công khai xong là đăng được, vừa thôi công khai là bị 409.
  - **Ảnh nhiều cỡ:** cạnh mỗi địa chỉ có một đối tượng `PublicImage` (`og_image`, `featured_image`, `photo`, `image`, `mobile_image`, và ngay trong
    `body_images`; `menus`: `feature.image`): địa chỉ, rộng, cao, `sizes` từ hẹp tới rộng, đủ dựng `srcset`. Giữ các trường `…_url` cũ: chỉ cần `src` thì
    dùng chúng. Không lưu gì: ảnh thu nhỏ dựng xong sau lúc tải lên thì tự có thêm. Rộng / cao là `null` với ảnh tải lên trước core 0.5.0.
  - Bản nháp, banner, hồ sơ tác giả vẫn nhận ảnh chưa công khai (soạn trước, công khai sau); endpoint công khai trả `null`
    cho tới khi công khai. Bài đã đăng từ trước bản này không bị gỡ, chỉ thiếu địa chỉ ảnh. Xem trước bản nháp chỉ trả ID.
- **Đóng ảnh theo bản ghi** (`closing.rs`, `RecordFiles` của core, 23/12/2026): bỏ bài khỏi website mà ảnh vẫn mở bằng địa chỉ riêng thì coi như chưa bỏ.
  - Mục lưu trữ hay bị ẩn vì lý do pháp lý: đóng tạm, mở lại khi không còn lý do nào — chỉ ảnh bài còn dùng: ảnh đã bỏ khỏi bài trong lúc đóng thì đóng hẳn. Mục, tác giả, banner, chuyên mục / thẻ bị xoá: đóng hẳn. Module không có
    thùng rác; "lưu trữ" giữ vai đó. File bản ghi khác còn để hiện thì không đóng (luật của core).
  - **Gỡ về nháp thì KHÔNG đóng.** Gỡ thường để sửa rồi đăng lại, và file đang bị đóng thì `files` không cho ai công khai: ảnh mới thêm vào bản nháp sẽ không
    bao giờ đăng được. Bản nháp chưa đăng lần nào cũng để ảnh công khai như vậy. Muốn ảnh thôi mở thì lưu trữ.
  - Banner tắt hay hết giờ cũng không đóng ảnh, cùng lý do. Ảnh chân dung bị thay hay bỏ khỏi hồ sơ thì đóng (dữ liệu cá nhân); ảnh bỏ khỏi bài, banner thì là một
    lần sửa, file vẫn của thư viện.
  - Lệnh đổi trạng thái xếp job `content.settle_entry_files` cùng transaction và gọi core ngay sau commit. Job đọc mục như lúc nó chạy, nên tới muộn không mở lại
    ảnh vừa phải đóng. Xoá tác giả, banner, chuyên mục thì event của lệnh đó làm lại. Đều chạy khi khách chỉ đọc.
  - Đăng thẳng từ lưu trữ, và gỡ ẩn kèm đăng bản đã sửa: mở đúng ảnh của bản nháp ngay trước transaction đăng (đã kiểm quyền), không đăng được thì đóng lại; một
    job xếp TRƯỚC khi mở, chạy sau 5 phút, đóng lại nếu tiến trình chết giữa chừng. Đóng lại là đóng cả mục, trừ ảnh chưa ai công khai (bị giữ thì không ai công khai được nữa để đăng) và ảnh bài khác đang hiện. Nên một lần
    đăng hỏng cũng đóng ảnh thư viện vừa thêm vào bản nháp của mục lưu trữ, nếu không bản ghi nào khác gắn nó. Đánh đổi: vài mili giây ảnh của bản đã sửa mở trước bài. Ảnh đã bỏ khỏi bài không bao giờ mở.
  - Lệnh tạo hay sửa hỏng thì gỡ liên kết vừa gắn chứ không đóng: ảnh thư viện vẫn công khai như trước lệnh đó.
  - Chỉ đóng được ảnh đã GẮN vào bản ghi. Ngược lại, bài đang hiện một ảnh mà chưa gắn được (ảnh còn riêng tư lúc ghi, của người khác) sẽ mất ảnh đó khi bài khác có gắn nó bị lưu trữ,
    ẩn hay xoá: đăng lại bằng tài khoản có `files.manage` thì hết. Lệnh ẩn thử gắn nốt bằng quyền người ẩn; vẫn không được thì nêu ở `visible_images`.
- Module `files` và ảnh:
  - Module `files` vắng mặt (chương trình rút gọn): đặt ảnh trả 503 `content.files_unavailable`, đăng bài không kiểm ảnh,
    không có địa chỉ ảnh, phần chữ vẫn chạy — nên `files` dùng "nếu có", không khai trong `depends_on`.

## Module `engage`

- Một module ba phần — form (`forms`), bản tin (`newsletter`), bình luận (`comments`) — do chủ dự án mở. Ba phần không gọi
  nhau; mỗi phần một file gốc (`forms.rs`…) có `Section` tự khai manifest, cấu hình, route, tool, job, event; file con
  trong thư mục cùng tên. Làm hết trên nhánh `claude/engage` rồi mới đưa lên `main` một lần. (chủ dự án, 22/12/2026)
- Migration `m0001_base` giữ phần chung (outbox, hàng đợi job, bộ đếm số lần gửi); `m0002` form, `m0003` bản tin, `m0004`
  bình luận, chia sẵn từ E0; đã lên `main` nên không sửa nữa. `m0005` chuyển sang hợp đồng ổn định của core 0.3 (bỏ bảng đếm riêng, thôi dùng cờ xác thực số,
  trạng thái "đang giữ suất"; thêm bảng số điện thoại của bài gửi). Hai cột cờ còn giữ để lùi được, bỏ ở một migration sau. **Khi nâng: dừng hết máy
  chủ bản cũ rồi mới `migrate up`** — bản cũ không chạy được với schema mới (form, đăng ký, báo vi phạm lỗi), và bài gửi nó ghi thiếu số điện thoại.
- **Tách / gộp khách** (`relocation.rs`, `newsletter/homes.rs`, `newsletter/links.rs`, `m0006`, `m0007`; việc người vận hành và cái gì đi ở mục "Tách / gộp
  khách"): mọi dòng đều ghi nút nên đi theo nút, kể cả bằng chứng đồng ý và sổ duyệt mà thứ nó nói tới đã xoá.
  - Lệnh chặn ở nút trên khai `binding_below`. Khoá duy nhất của danh sách không gửi tính theo `set_at_org_id` (nút lúc ghi, không đổi khi chép; lúc gộp về thì dòng chép trở lại nút gốc hay thành dòng của nút đang giữ): lời từ chối có
    một dòng ở nhánh và một dòng ở gốc, tính theo `org_id` thì bản chép trùng dòng của nhánh và mọi lượt tách bị chặn. Bản chép bị bỏ email,
    ghi chú, người ghi: người ở đó có thể chưa từng nhận gì của nhánh.
  - Việc "vừa sang khách khác" của bản tin chạy theo event của core, và chạy bù ở job đối chiếu khi event không tới (gói chưa có module). Để làm bù được mà không cần biết đã lỡ gì, dữ liệu tự nói về mình: dòng chép là dòng có `set_at_org_id` khác `org_id`; đợt gửi ghi khách đã xếp lượt
    (`run_tenant_id`), khác khách đang giữ thì không còn job nào chạy nó; đăng ký ghi thông báo đã đọc là của khách nào, cho mục đích nào (`notice_tenant_id`, `notice_purpose`), vì "phiên bản 1" của hai khách hay hai mục đích là hai thông báo khác nhau. Dòng chép không trả email và ghi chú qua API, dù chưa dọn (AI quyết, 28/12/2026).
  - `engage_comment_account` (tên hiển thị, của cả khách) ở lại khi tách: chép là đưa tên người chưa từng tới website đó sang khách khác. Tên đã in
    dưới bình luận đi theo bình luận. Khoá chính là (khách, tài khoản), nên người có ở cả hai khách không làm vướng lượt gộp.
  - `engage_newsletter_home` nhớ các khách mà dữ liệu từng ở (chỉ ID khách), và vẫn cần: HMAC địa chỉ tính bằng khoá của từng khách, mà người đã xoá dữ liệu
    thì chỉ còn HMAC — phải tra bằng khoá của mọi khách cũ, không thì người đã từ chối lại nhận thư. Core không cho module biết dữ liệu từng ở đâu. Link trong
    thư thì không dùng bảng này nữa: `TenantDirectory::link_tenants`.
  - Trang lựa chọn trong thư cũ nằm ở website của khách ĐÃ GỬI. Core chỉ cho trang trên một tên miền chạm khách của nó, nên khi khách của trang đúng là khách
    ghi trong token thì hỏi lại không kèm trang; trang của khách thứ ba vẫn không mở được gì.
  - Job của đợt gửi CỐ Ý không đi theo đợt: không thư nào đi trước khi có người xem, kể cả khi job tới trước event báo tách xong.
- **Công tắc theo khách** (`switches.rs`): cài đặt `engage.forms_enabled`, `engage.newsletter_enabled` (mặc định bật),
  `engage.comments_enabled` (mặc định TẮT, lý do ở mục bình luận dưới đây); website hỏi `GET /public/features`. Tắt chỉ
  chặn gửi mới: xác nhận, huỷ đăng ký, xoá / xuất dữ liệu, báo vi phạm, duyệt và gỡ bình luận luôn chạy. Không dùng cờ tính năng của kernel (`Manifest::flags`):
  còn `unstable`, và đây là lựa chọn của khách chứ không phải mở dần tính năng.
- **Gửi thư qua `Mailer::send_in`** (`mail.rs`): thư xếp hàng CÙNG transaction với dòng dữ liệu sinh ra nó, nên không có job trung gian, không có
  trạng thái "đã giữ suất mà chưa gửi": hoặc có cả hai, hoặc không có gì.
  `mail` khai trong `depends_on`: thiếu nó thì `engage` không chạy.
- **Chống spam dùng `antispam` và `throttle` của core** (`limits.rs`, hai bảng do `HelperTable` dựng ở `m0005`; core tự dọn):
  - Người gửi form / đăng ký bản tin mà CHƯA đăng nhập phải kèm `form_token` (lấy ở `GET /api/v1/antispam/token?scope=engage:form` hay
    `engage:newsletter`) và `challenge` (câu đố ALTCHA) khi máy chủ bật. Website cũ chưa gửi token thì bị từ chối: đổi API có chủ ý.
  - Phán quyết "cách ly" của core đưa bài form vào `spam` kèm lý do; bản tin vẫn nhận vì thư xác nhận hai bước đã là lần kiểm.
  - `claim` (đánh dấu token đã dùng) nằm trong transaction ghi bài: ghi hỏng thì token còn dùng được, gửi đồng thời chỉ một bài vào. Gửi lại đúng
    bài đó thì trả lời như lần đầu; gửi thứ KHÁC bằng token đã dùng thì 400 `engage.form_token_used` (im lặng thì người vừa sửa email gõ sai tưởng
    đã gửi). Website lấy token mới cho mỗi lần gửi. Bài không được ghi thì trả lại lượt đếm theo email và theo form.
  - Hai route nhận bài không đánh dấu `no_store`: core không giữ câu trả lời như vậy cho `Idempotency-Key`, bên gọi có danh tính gửi lại sẽ nhận lỗi.
  - GIỮ ô bẫy, trần theo email và trần theo địa chỉ mạng của mình thay vì giao cho core: core BỎ HẲN bài dính bẫy hay quá trần email, còn `engage`
    giữ ở `spam` để người phụ trách lấy lại được; trần theo mạng chỉ áp cho người chưa đăng nhập. Khoá đếm là HMAC, không lưu IP hay email.
  - Khung giờ cố định: quanh lúc đổi khung lọt tối đa hai lần trần. Lớp giới hạn chung theo địa chỉ của core vẫn chạy phía trước.
- **Dữ liệu cá nhân của người không có tài khoản** (`people.rs`, `SubjectData`, đăng ký ở `start` VÀ `dormant` nên module tắt vẫn chạy): khi module
  `privacy` xử lý yêu cầu của một email hay số điện thoại, mỗi phần tự xuất / xoá phần của mình; không nghe `privacy.subject_erased`. Email và số
  điện thoại lưu dạng `Subject::…normalized()` có index; số gõ kiểu trong nước (`09…`, `84…`, bỏ số 0, thừa số 0) đổi sang `+84…` trước khi so. Ô số điện thoại từ chối số không đổi được
  (đầu số tổng đài, số nước ngoài thiếu `+`): lưu lại thì không tìm ra khi chủ số đòi xoá.
  - Lệnh xuất / xoá theo email của từng phần (`engage.<phần>.export` / `.delete`) GIỮ LẠI bên cạnh: chúng theo nhánh của người gọi, còn `privacy`
    xử lý cả khách.
  - Xoá theo email cũng gỡ địa chỉ đó khỏi `notify_emails` của các form.
  - Bài form cũ (trước `m0005`) có một dòng trống trong bảng tra; yêu cầu đầu tiên theo số điện thoại của khách đọc mọi số trong các bài đó.
  - Tìm theo câu trả lời, không biết ai là người gửi: bài do người khác gửi mà nhắc đúng email / số của một người (form giới thiệu bạn bè) cũng nằm
    trong bản xuất và cũng bị xoá. Bản xuất nêu `matched_fields` (ô nào khớp): người xử lý yêu cầu phải che phần của người gửi trước khi trả.
  - Phần luật bắt giữ lại (nhật ký đồng ý đã bỏ email) thì người xử lý yêu cầu ở `privacy` báo cho người đó; chỉ lệnh xoá theo email của `engage`
    tự gửi thư báo. Thư đã xếp ở hàng đợi `mail` (cả bản tin) và nhật ký thư giữ tới hết hạn của module `mail`.
- **Khách của link trong thư** (token xác nhận, lựa chọn, huỷ một chạm): token mang khách (`link_token`), route nhận bằng `OptionalTenant` rồi
  `link_tenants` (đi theo dữ liệu qua tách / gộp khách); manifest khai `cross_tenant` kèm lý do. Token của khách khác, khách không còn hay token sai trả cùng một
  lỗi 404. Khách trong token đang bảo trì hay bị ngừng thì trả đúng lỗi đó (503, 403), KỂ CẢ huỷ một chạm: trả "xong" hay "link sai" thì hộp thư không gọi lại và
  lời từ chối mất.
  Link kiểm lại tên miền của khách lúc GỬI (`SiteLinks`), không chỉ lúc đặt cài đặt. Header huỷ một chạm dùng `AUTOXIDE_HTTP_PUBLIC_URL` của
  core (phải `https`) cho mọi khách; hai cài đặt cũ `APP_ENGAGE_API_URL` và `engage.link.newsletter_api` đã bỏ.
- **Bản tin và sổ đồng ý của `privacy`** (`purpose.rs`): khách đặt `engage.newsletter_purpose` (mã một mục đích dựa trên sự đồng ý, đã công bố thông
  báo) thì đăng ký phải kèm `notice_version`, xác nhận mới ghi đồng ý vào `privacy`, và mỗi thư chỉ gửi khi đồng ý còn hiệu lực. Để trống thì chỉ có
  bằng chứng trong `engage` như trước. Đã đặt mà mục đích không dùng được thì KHÔNG nhận đăng ký, KHÔNG gửi (409), không âm thầm bỏ qua. Không
  nhập danh sách khi đã đặt: người nhập không đồng ý thay người đọc được. Người đang nhận mà đồng ý ở sổ chung không có hay hết hiệu lực (đăng ký trước
  khi nối, thông báo mới phải xin lại, đã rút) thì đăng ký lại là được hỏi lại qua thư. Rút đồng ý hay phản đối ở trang TÀI KHOẢN, `privacy` ghi cho tài
  khoản chứ không cho địa chỉ: `engage` nghe hai event của nó và coi là từ chối mọi bản tin. Core VÔ HIỆU đồng ý của tài khoản (kênh `voided`: người đại diện theo pháp luật được ghi hay đổi, tài khoản bị khoá vì có thể đã bị chiếm;
  điều phối quyết 26/12/2026, theo hướng an toàn): dừng mọi bản tin và rút luôn đồng ý ghi theo địa chỉ email, muốn nhận lại phải đăng ký và xác nhận lại. Không coi là lời từ chối: không vào danh sách không gửi, không có thư báo. Thư không kèm `withdrawal_token` của `privacy`: link từ chối của `engage`
  đã rút cả hai nơi (từ chối mọi bản tin rút luôn ở `privacy`, qua job), thêm link thứ hai chỉ gây nhầm.
- **Thông báo** (`notice.rs`, 24/12/2026): ba loại, qua `notifications` của core "nếu có", người nhận tắt được từng loại, từng kênh:

  | Loại | Khi nào | Người nhận | Kênh |
  | --- | --- | --- | --- |
  | `engage.submissions_waiting` | có bài form mới chưa ai đọc | `engage.forms.review` | hộp thư ứng dụng (form đã có thư riêng cho từng bài ở `notify_emails`) |
  | `engage.comments_waiting` | bình luận chờ duyệt, hay có báo vi phạm / yêu cầu gỡ | `engage.comments.moderate` | ứng dụng, email |
  | `engage.campaigns_stopped` | HỆ THỐNG dừng hay không gửi được một đợt bản tin (`error_code` có giá trị); người bấm tạm dừng thì không báo | `engage.newsletter.send` | ứng dụng, email |

  - **Gộp theo khung giờ, không cần bảng:** event đầu tiên của khung xếp một job chạy khi hết khung (một giờ; đợt gửi: 10 phút), khoá của job còn giữ sau khi chạy nên tối đa một lượt mỗi khung mỗi loại. Job hỏi lại
    lúc gửi: việc đã xong thì thôi. Một giờ chứ không 24 giờ như `moderation`: báo cáo bình luận có hạn 48 giờ. Tối đa một tin mỗi giờ mỗi loại: (chủ dự án, 24/12/2026)
  - **Ai nhận:** những người có quyền tới một nút có việc, mỗi người một tin dù bao nhiêu nút (`Recipient::HoldersAcross`). Người không với tới nút nào có việc thì không nhận.
  - Không nêu tên, chữ, số lượng. Nghe event nên không thêm việc vào transaction của người gửi. Chạy cả khi khách chỉ đọc. Tách khách: lượt báo đang chờ ở lại khách cũ; gộp khách: lượt đang chờ mất. Cả hai trường hợp, khách nhận được báo từ việc mới đầu tiên; danh sách việc vẫn đủ.
  - **Trang quản trị phải có** (link trong thông báo): `/engage/form-submissions?status=new`, `/engage/comments/queue`, `/engage/newsletter/campaigns`. Trang `queue` phải hiện CẢ bình luận chờ duyệt (`GET /engage/comments?status=pending`) lẫn báo vi phạm chưa xử lý (`GET /engage/comment-reports`): bình luận
    bị báo vẫn đang hiện, không nằm trong danh sách chờ duyệt.
- **File CSV của bản tin** (`newsletter/files.rs`, 24/12/2026):
  - **Xuất** `GET /newsletter/lists/{id}/subscribers/export` (`engage.newsletter.export`): mỗi đăng ký một dòng, kèm bằng chứng đồng ý (chữ, nguồn, lúc đồng ý). Dựng ngay trong request, KHÔNG lưu file trên máy chủ như `catalog`:
    file nằm chờ là thêm một bản sao phải xoá khi có người đòi xoá dữ liệu. Đọc database từng 500 dòng, nhưng cả câu trả lời nằm trong bộ nhớ. Core gửi luồng được (`StreamedDownload`), nhưng vừa đọc vừa gửi thì lỗi giữa chừng để lại một file thiếu dòng mà người nhận khó biết; dựng xong mới gửi thì hoặc đủ, hoặc báo lỗi. Vì vậy trần thấp, 20.000 dòng hay 8 MiB, quá thì 409 và chia theo ngày. Ghi nhật ký `kernel.sensitive_data_read` TRƯỚC khi đọc.
  - **Nhập** `POST /newsletter/lists/{id}/import-file` (`engage.newsletter.manage`): đúng đường của `import`, nên bằng chứng đồng ý bắt buộc, bỏ qua người đã từ chối / đã đòi xoá, không nhập được khi khách nối mục đích của `privacy`, agent chờ người duyệt. Cột
    `email`, `name`, `locale`, tối đa 5.000 người. Cột bằng chứng của file xuất bị TỪ CHỐI chứ không lờ đi: người nhập phải khai bằng chứng cho lần nhập này. Có dòng sai thì không ghi ai (`lines.<dòng>.<cột>`); ghi từng 1.000 người, đứt giữa chừng thì gửi lại cả file.
  - Không dùng khung `imports` của core: nó giữ tạm cả file (có email) trong database tới khi chạy xong.
- **Không dùng khung xuất của core** (`Manifest::exporters`) cho người đăng ký và bài gửi form: khung đó giữ file trên máy chủ (mặc định 7 ngày) để tải sau. File ở đây toàn dữ liệu cá nhân, và một bản sao
  nằm chờ thì lệnh xoá theo email không chạm tới. Hai đường xuất dựng file trong bộ nhớ, trả thẳng cho người hỏi, không để lại gì.
- **Tìm kiếm chung** (`find.rs`, AI quyết 24/12/2026) có form, danh sách bản tin, đợt gửi. KHÔNG có bài gửi form, người đăng ký, bình luận: đó là dữ liệu cá nhân. Mỗi lần đọc chúng phải ghi nhật ký (`kernel.sensitive_data_read`) và phải có việc cần
  làm, còn ô tìm chung hỏi mọi module mỗi lần gõ, nên gõ một cái tên để tìm thứ khác cũng thành đọc dữ liệu của người đó. Cần tìm người thì vào đúng màn của module.
- **Số liệu tổng quan** (`figures.rs`): bài form `new`, bình luận `pending`, người có ít nhất một đăng ký `subscribed` (ở hai nút là hai người, như danh sách). Theo quyền ĐỌC của từng phần, vì con số phải khớp danh sách mở ra từ nó. Đếm không đưa dữ liệu của ai ra
  nên không ghi nhật ký đọc. Báo vi phạm chưa xử lý không nằm trong số bình luận chờ duyệt: bình luận bị báo mà chưa bị ẩn vẫn là `published`.
- **Tool MCP cố ý không có:** nhập người đăng ký (người nhập chịu trách nhiệm về bằng chứng đồng ý); tải file CSV (tool danh sách trả cùng dữ liệu theo trang); tìm / xuất / xoá theo email ở form và bản tin (email nằm trong lời gọi tool sẽ ở lại
  lịch sử của agent, đúng thứ người ta vừa đòi xoá; xoá một người đăng ký thì theo ID). Mọi việc quản trị khác của REST có tool cùng quyền, cùng dấu chờ duyệt.
- **Bình luận không nhập, không xuất hàng loạt:** nhập là đưa lời của người khác lên website mà bỏ qua bước xác thực tài khoản và kiểm duyệt; chỉ xuất theo từng người khi họ yêu cầu, đã có ở phần dữ liệu cá nhân. (chủ dự án, 24/12/2026)
- **Form** (E1):
  - Khoá form duy nhất trong cả khách (website hỏi form chỉ bằng khoá, không cần `site`); không đổi được sau khi tạo.
  - Mỗi lần đổi trường, ngôn ngữ gốc hay hạn lưu (thứ người gửi được báo) sinh `fields_version` mới, giữ mọi phiên bản: bài cũ hiện đúng nhãn lúc gửi. Website
    phải gửi lại `fields_version` và `locale` đã hiện; khác phiên bản đang dùng thì 409 `engage.form_changed` — không nhận
    bài điền theo chữ đồng ý cũ, vì bằng chứng lưu lại sẽ sai.
  - Ô đồng ý có mục đích (`processing` / `marketing` / `other`). Form có trường nào ngoài kiểu chọn (kể cả số, ngày, trường ẩn)
    thì phải có đúng một ô `processing` và ô đó bắt buộc; ô `marketing`, `other` không được bắt buộc; chữ đồng ý phải có ở mọi
    ngôn ngữ của form; không có chỗ khai đánh dấu sẵn. Bằng chứng (nguyên văn chữ, ngôn ngữ, phiên bản, giờ) lưu cùng bài gửi.
  - Bài đáng ngờ (ô bẫy có chữ, quá 10 bài / email / giờ, quá 3 link, trùng nội dung trong 24 giờ) vào `spam`, không bỏ hẳn: đoán
    nhầm thì người phụ trách còn lấy lại được. Quá 20 bài / địa chỉ mạng / giờ thì 429.
  - Hạn lưu: 365 ngày (form tự đặt 1–3.650, không có "giữ mãi"), spam 30 ngày. Kéo dài hạn không áp cho bài cũ (người gửi đã
    được báo hạn cũ, cột `kept_until`). Rút ngắn thì áp cả cho bài cũ, tức là xoá hẳn: cần thêm `engage.forms.delete` và phải do
    người làm, agent bị từ chối. Agent xoá form, bài gửi, dữ liệu theo email thì chờ người duyệt. Job hằng giờ xoá hẳn, cả khi
    module tắt; riêng việc rút hạn bài cũ là job một lần, module tắt trước khi nó chạy thì bài giữ hạn đã báo tới khi bật lại.
    Job rút hạn đổi `expires_at` mà không đổi `ETag` của bài gửi, để không làm hỏng lần sửa đang dở của người khác.
  - Không lưu địa chỉ IP trong bài gửi (nhật ký của core có); địa chỉ trang gửi bỏ phần sau `?` và `#`. Bài gửi lúc đang đăng nhập
    gắn với tài khoản chỉ để xuất / xoá theo tài khoản, và chỉ khi form có ô `processing`; không trả qua API.
  - Nút (website) đang khoá: form của nút trả `open: false` và không nhận bài (`org_frozen`), như bình luận và đăng ký bản tin.
  - Mọi lần đọc câu trả lời ghi nhật ký `kernel.sensitive_data_read`. Tìm / xoá theo email dùng `POST` với email trong thân
    request: địa chỉ URL bị ghi vào log. Chỉ thấy email là CẢ câu trả lời của một trường, không thấy email nhắc trong đoạn văn.
    Bản tin cũng vậy từ 28/12/2026: `POST /engage/newsletter/subscribers/search`, `POST /engage/newsletter/blocked/search`; hai `GET` cùng tên thôi nhận `email`. Đổi hợp đồng API có chủ ý, trang quản trị phải gọi địa chỉ mới (AI quyết).
  - CSV tối đa 5.000 bài hay 32 MiB mỗi file, quá thì 409 và lọc theo ngày. Dấu `'` chặn công thức thêm cả bên trong ô, sau `;`,
    tab, xuống dòng (bảng tính dùng dấu phân cách khác sẽ cắt ô ở đó).
  - Trần 64 KiB áp cho câu trả lời đã kiểm; thân request của route gửi tối đa 128 KiB (`Routes::body_limit`), của bản tin 32 KiB.
  - **Bản sao ngoài tầm lệnh xoá:** thư báo mang câu trả lời — hàng đợi của module `mail` giữ thêm khoảng 7 ngày, hộp thư người nhận
    giữ tới khi họ xoá. Trả lời yêu cầu xoá dữ liệu phải nói tới phần này. Nhân viên nghỉ việc thì gỡ địa chỉ của họ khỏi
    `notify_emails` bằng tay: xoá TÀI KHOẢN không gỡ hộ (form chỉ giữ địa chỉ, không biết là của tài khoản nào); xoá theo EMAIL ở `privacy` thì có.
- Câu trả lời của endpoint gửi công khai giống hệt nhau dù bài được nhận, bị giữ hay bị bỏ, kể cả quá trần theo email; chỉ khác
  khi token form thiếu, sai, đã dùng (400), quá trần theo địa chỉ mạng / tài khoản (429 `engage.too_many_submissions`) và khi phần đó
  đang tắt (409); đăng ký bản tin không cho biết
  email đã có trong danh sách hay chưa.
- **Gọi hộ bằng API key** (máy chủ website gọi thay khách), agent, app, nhân viên nền tảng vào hộ: dữ liệu KHÔNG gắn vào chủ key — một chỗ
  quyết (`people::own_session`) cho cả bài gửi form, xác nhận bản tin, báo vi phạm và viết bình luận. Gắn nhầm thì bản xuất của chủ key lộ
  dữ liệu khách, và xoá tài khoản chủ key xoá sạch người đăng ký.
- **AI agent:** xoá hẳn và gửi thư hàng loạt chờ người duyệt, ở CẢ tool và route REST (core dặn agent bị tool từ chối thì gọi REST). Gồm
  gửi / hẹn / tiếp tục đợt gửi, xoá đợt / danh sách / người đăng ký / dữ liệu theo email, nhập danh sách, xoá bình luận, xoá form và bài gửi.
  Lần duyệt gắn với phiên bản ở `If-Match` (core): agent bỏ trống hay gửi `*` thì 428, thư bị sửa sau khi duyệt thì 412.
  **Bản sao trong yêu cầu duyệt:** core giữ thân request (có thể có email) khoảng 31 ngày; người có email đó đòi xuất hay xoá dữ liệu thì core
  tìm ra và xoá cả ở đây.
- **Khách ở chế độ chỉ đọc** vẫn làm được việc luật đặt hạn hay là quyền của người có dữ liệu: duyệt, gỡ, ghi yêu cầu gỡ, chặn, báo vi phạm,
  tự xoá bình luận, tìm / xoá bài gửi theo email, từ chối, xuất và xoá của bản tin, tạm dừng và huỷ đợt đang gửi. Dấu `allowed_while_read_only` đặt ở route, job, đăng ký event
  và tool MCP tương ứng, có tác dụng cả khi gói dịch vụ của khách ở mức chỉ đọc. Xác nhận đăng ký, thêm danh sách nhận ở trang lựa chọn thì KHÔNG
  (403 `tenant_read_only`): đó là đồng ý mới, core cũng không nhận; link còn hạn 7 ngày nên bấm lại sau được.
- **Quyền:** đọc dữ liệu cá nhân (`engage.<phần>.read`, `.export`) là `SensitiveData`; xoá hẳn tách thành `.delete`
  (`Destructive`, phải xác nhận lại), gồm cả xoá theo email; việc đảo ngược được (`.manage`, `.review`, `.moderate`) là ghi
  thường. `.delete` KHÔNG xoá nhật ký đồng ý / từ chối và nhật ký duyệt; bình luận đã gỡ vì vi phạm thì từ chối xoá (409)
  tới hết hạn giữ — luật bắt lưu (bảng dưới).

- **Bản tin — danh sách và đồng ý:** mỗi danh sách một ngôn ngữ, một mục đích, một câu đồng ý do MÁY CHỦ giữ (có số phiên bản);
  website hiện đúng câu đó và gửi lại số phiên bản, nên nhật ký luôn có nguyên văn điều người đăng ký đã đọc. Đổi câu thì form cũ bị từ
  chối, bằng chứng cũ giữ câu cũ.
- **Bản tin — đăng ký công khai chỉ ghi một dòng chờ;** job mới tra địa chỉ rồi gửi thư, nên nội dung lẫn thời gian trả lời đều không
  cho biết ai đang đăng ký. Hàng đợi job và event chỉ mang ID. Xoá dòng chờ và xếp thư nằm trong một
  transaction nên job chạy lại không gửi hai thư. Token trong link là HMAC của ID lá thư bằng khoá máy chủ (không đoán được), database chỉ giữ băm.
- **Bản tin — từ chối:** huỷ một chạm rời đúng danh sách của lá thư (một người có thể nhận nhiều danh sách); "từ chối mọi bản tin" (trang
  lựa chọn, email, điện thoại) rời mọi danh sách ở mọi nút — kể cả nút người ghi hộ không có quyền — và đưa địa chỉ vào danh sách không
  gửi của cả khách, chỉ tự gỡ khi chính họ đăng ký lại và xác nhận. Danh sách không gửi giữ mỗi lý do một dòng. Mỗi lần từ chối đúng một thư báo. Nhập danh sách bỏ qua người đã từ chối, đã yêu cầu xoá, hay bị chặn.
- **Bản tin — xoá dữ liệu:** xoá hẳn người đăng ký; nhật ký và dòng "không gửi" bỏ email, còn HMAC theo khách (khoá cũ ở
  `AUTOXIDE_SECRET_KEY_PREVIOUS` vẫn tra được: bỏ khoá cũ đi thì không nhận ra địa chỉ đã xoá từ trước nữa). Thư báo xoá gửi thẳng, không
  qua job, và là thư riêng tư của core (`private_recipient`) để email không nằm lại trong hàng đợi. Người xoá chỉ có quyền ở một nhánh mà
  nhánh khác còn giữ địa chỉ thì trả `elsewhere: true` và CHƯA viết thư, vì thư sẽ nói sai. Xoá theo tài khoản (`USER_DELETED`) không gửi thư
  báo của bản tin: core đã xử lý yêu cầu xoá tài khoản.
- **Bản tin — xoá danh sách ghi thêm một dòng nhật ký cho từng người đang nhận:** hạn giữ bằng chứng tính từ lúc xoá, không phải từ lúc họ
  đồng ý.
- **Bản tin — địa chỉ nối vào tài khoản chỉ khi người đó xác nhận lúc đang đăng nhập:** gõ email của người khác vào form không cho xem hay
  xoá được đăng ký của họ. Đã nối ở một website thì xuất / xoá theo tài khoản gồm cả đăng ký cùng địa chỉ ở website khác của khách: họ đã
  chứng minh hộp thư là của mình. Hai tài khoản cùng xác nhận một hộp thư thì xoá một tài khoản cũng xoá đăng ký chung.
- **Bản tin — ngoại lệ về nhánh:** "không gửi" áp cho cả khách, nên người nhập danh sách biết được số địa chỉ bị bỏ qua (`refused`) dù lời từ
  chối ở nhánh khác. Không nói địa chỉ nào hay vì sao.
- **Bình luận** (`comments/`, E3; mọi con số luật đặt nằm ở `comments/law.rs`):
  - Bài hỏi qua `content::api` ở mỗi request: chỉ bài ĐANG đăng (đúng `site` nếu gửi) mới đọc / viết được, nên gỡ hay lưu trữ
    bài là bình luận ẩn ngay, không cần nghe event đó. Chỉ nghe `content.entry_transferred` (mọi dòng của luồng đổi nút) và
    `content.entry_deleted` (đóng luồng, xoá sau 30 ngày); không tin nội dung event mà hỏi lại `content` rồi chỉnh, ghi xong
    hỏi lại lần nữa, nên event trễ, trùng, sai thứ tự đều vô hại.
  - Chỉ phiên đăng nhập của chính người đó viết được: API key, agent, app, nhân viên nền tảng vào hộ khách bị từ chối; không có
    tool MCP viết bình luận. Xác thực, chặn, đóng luồng kiểm trong transaction ghi.
  - Tên hiển thị chép vào từng bình luận lúc gửi: người duyệt duyệt cả tên, đổi tên sau không đổi bình luận cũ và tên mới phải
    chờ duyệt lại. Duyệt một bình luận cũ không lấy lại lòng tin của tên mới đã được duyệt. Bị đánh dấu spam hay gỡ vì vi phạm thì các bình luận sau chờ duyệt lại từ đầu.
  - Chữ thuần (NFC, tối đa 3000 ký tự); HTML dựng khi đọc, chỉ có `<br>` và `<a>`; link chỉ `http(s)` tới tên máy ASCII, không
    `user@`. Từ nghi ngờ (`engage.comments_held_words`) so nguyên từ, GIỮ dấu: bỏ dấu thì từ xấu trùng với từ thường.
  - Gửi xong trả 202 giống nhau dù hiện ngay, chờ hay bị coi là spam; người viết xem `GET …/comments/mine`, ở đó spam cũng ghi
    "đang xem xét".
  - Một lệnh `POST …/moderate` cho cả bốn quyết định (cho hiện, từ chối, spam, gỡ); quyết định nào cũng đóng các báo cáo đang mở
    của bình luận đó. Báo cáo mới tới thì phiên bản đổi: người duyệt đang mở bản cũ nhận 412, không đóng nhầm việc chưa thấy.
    Còn yêu cầu gỡ đang mở (cơ quan, tự phát hiện) thì chỉ được gỡ, hay cho hiện kèm lý do; từ chối / spam bị 409, vì sẽ
    đóng yêu cầu mà không giữ bản gốc, không tính vi phạm. Bình luận vốn đã bị từ chối / spam thì giữ nguyên được kèm lý do,
    ghi là bác yêu cầu: không phải cho quảng cáo hiện ra để đóng việc.
  - Tự ẩn cần báo cáo từ 3 MẠNG khác nhau (IPv6 gom /48), không phải 3 tài khoản: một người báo lúc đăng nhập rồi lúc đăng
    xuất vẫn tính một (người có sẵn ba mạng riêng, vd nhà IPv4, nhà IPv6, 4G, vẫn lách được). Báo cáo cùng mạng vẫn vào hàng việc với hạn 48 giờ.
  - Người duyệt đã bác báo cáo thì báo thêm chỉ vào hàng việc, không tự ẩn lại (tới khi người viết sửa chữ): một nhóm người
    không thay nhau báo để ẩn mãi một bình luận được.
  - Từng bị gỡ vì vi phạm thì bản gốc giữ đủ 24 tháng kể cả khi được khôi phục, bị từ chối, người viết xoá hay tài khoản bị xoá
    (`kept_until`). Khôi phục khi người viết đã xoá tài khoản, hay đã tự xoá bình luận đó: thôi tính vi phạm, không đưa tên và chữ trở lại website.
    Hai điều này ghi trên chính bình luận (`author_forgotten_at`, `withdrawn_at`, `m0009`), không suy từ riêng sổ tài khoản: sổ ở lại khách cũ khi tách, và dấu trong đó chỉ giữ 30 ngày. Không có dấu là người viết còn đó.
    Người viết xoá lúc đang bị báo: ẩn ngay, chữ ở lại tới khi có quyết định, vẫn tính vi phạm được.
  - Số lần vi phạm đếm từ chính các bình luận đã gỡ (không bộ đếm riêng; khôi phục là bớt một lần), theo tài khoản trên MỌI
    website của khách vì luật đếm theo tài khoản: người duyệt một nhánh thấy con số chung, không thấy bình luận nhánh khác. Máy
    chỉ đề nghị chặn (đề nghị vô thời hạn xét cả lệnh chặn theo yêu cầu cơ quan ở nhánh khác); lệnh chặn có hiệu lực ở nút đặt và các nút dưới.
  - Nút (website) đang khoá: không nhận bình luận mới, nhưng duyệt, ghi yêu cầu gỡ và chặn vẫn chạy (`scope::duty`, chỉ kiểm
    quyền và phạm vi) — hạn 6 / 24 giờ không dừng theo việc khoá nút. Các việc này đòi cả `engage.comments.read`.
  - Hạn khác (không có luật bắt giữ): từ chối / spam 90 ngày. Nhật ký duyệt, báo cáo đã xử lý, lệnh chặn đã hết: 24 tháng, chỉ
    giữ ID tài khoản, không giữ chữ của bình luận.
  - Xem bình luận, báo cáo, tài khoản bình luận ở trang quản trị ghi nhật ký `kernel.sensitive_data_read`, như form và bản tin.
  - `mine` không trả chữ của bình luận đã gỡ, chỉ trạng thái và căn cứ; chữ gốc vẫn có trong bản xuất dữ liệu cá nhân của người viết. CDN giữ bản cũ tối đa 60 giây.
  - Người báo và mạng của họ nhận ra bằng HMAC theo từng bình luận, xoá khi việc xong.
  - Tài khoản đã xác thực số chưa thì hỏi `AccountVerification` của core lúc viết, không giữ cờ riêng: gỡ số là hết quyền viết ngay. Chỉ nhận số do
    chính chủ tài khoản xác thực, không nhận số quản trị viên đặt hộ.
  - Tài khoản bị xoá để lại một dòng rỗng (ID, giờ xoá) 30 ngày: request của phiên cũ tới trễ không viết được nữa. Gộp khách thì dấu đó có thể gặp một tài khoản cùng ID còn sống ở khách kia: ai còn số đã xác thực thì chọn lại tên là viết tiếp được (core xoá số cùng lúc với tài khoản), tên
    phải duyệt lại, lệnh chặn giữ nguyên.
  - Chặn được mọi người còn bình luận ở nút của mình, kể cả ở khách vừa tách chưa có dòng nào cho họ trong sổ tài khoản, hay chỉ biết họ qua lệnh chặn được chép sang (AI quyết, 28/12/2026). Lệnh chặn còn hiệu lực thì job dọn không xoá, dù một tài khoản cùng ID đã bị xoá ở khách vừa gộp vào.
  - **Module bị tắt rồi bật lại, hay gói của khách tạm không có nó** (`reconcile.rs`): kernel không giao event trong lúc đó (trừ xoá tài khoản). Khi module chạy
    lại, core xếp cho khách đó job `engage.reconcile`: bài đã xoá thì hẹn xoá bình luận, bài đã đổi nút thì luồng đi theo; bản tin làm bù việc của lượt tách / gộp đã lỡ. Muốn ngừng nhận bình luận thì vẫn
    tắt công tắc `engage.comments_enabled`: tắt module là mất cả trang duyệt.

- **Bản tin — đợt gửi:** nháp → hẹn / gửi → đang gửi → xong; tạm dừng, tiếp tục, huỷ. Gửi và hẹn cần `If-Match` nên thứ được gửi là đúng bản
  người gửi đã đọc; sửa đợt đã hẹn thì về nháp. Tới giờ hẹn kiểm lại quyền người hẹn (`Rights::Standing`). Đợt đã gửi không xoá được: là
  bằng chứng gửi gì, cho ai, lúc nào. Thư thử chỉ tới địa chỉ người gửi hay cài đặt `engage.newsletter_test_emails`: với người khác, thư thử là
  quảng cáo họ chưa đồng ý nhận.
- **Bản tin — mỗi thư một transaction:** khoá người nhận, kiểm lại đăng ký, đồng ý và danh sách không gửi, đếm trần 24 giờ (khoá theo địa chỉ), xếp thư
  vào hàng đợi `mail` (`dedupe_key` là ID dòng giao thư) và ghi "đã gửi" — tất cả cùng commit. Quá trần thì hoãn.
- **Bản tin — nhịp trao theo mức gửi của `mail`:** đọc mức đang áp cho khách (`Mailer::rate`: máy chủ, gói, cài đặt riêng) và trao tối đa 4/5 mức đó, đếm cửa
  sổ trượt từ bảng giao thư vì khung của `mail` không theo giờ tròn. Phần còn lại dành cho thư khác của cửa hàng, và để thư chờ ở bảng của module chứ không ở hàng đợi của `mail`.
  `APP_ENGAGE_NEWSLETTER_PER_MINUTE`, `…_PER_HOUR` chỉ để hạ thêm (mặc định 0: không hạ).
- **Bản tin — hỏi lại ngay trước khi thư ra:** `mail` gọi `MailRecheck` của module cho từng thư đã xếp hàng. Người nhận đã từ chối hay huỷ đăng ký, đồng ý không còn, đợt đã HUỶ thì thư bị bỏ,
  kể cả thư chờ lâu vì máy chủ thư hỏng. Đợt chỉ TẠM DỪNG thì thư đã trao vẫn đi: bỏ nó thì tiếp tục đợt không gửi lại được. Thư bị bỏ ở bước này vẫn đếm là đã gửi trong số liệu của đợt và trong trần 24 giờ: `mail` không báo lại là nó đã bỏ.
- **Bản tin — nhãn, chân thư, header do máy chủ dựng lúc gửi;** thiếu cài đặt nào thì 409 nêu tên (xem trước ở `GET /newsletter/readiness`).
  Thân HTML lọc bằng thư viện `ammonia` theo danh sách thẻ trình bày, không `style` / `class`, nên không che được chân thư; chân thư có
  `clear:both` nên bảng căn trái / phải không kéo nó lên cạnh nội dung. Trước khi lọc,
  viết lại thẻ định dạng (`b`, `i`, `font`…, cả `html`, `body`: không thuộc tính; `a` chỉ còn `href`, `title`) và chặn quá 5.000 thẻ: luật HTML mở lại thẻ chưa
  đóng ở mỗi đoạn, kèm thuộc tính, nên một thân vài chục KB dựng khéo có thể ăn hết bộ nhớ máy chủ.
- **Bản tin — thân thư tối đa 80 KiB HTML, 20.000 ký tự chữ;** ảnh, ô bảng cao quá 2.000 (cộng lại quá
  10.000) và quá ba dòng trống liền nhau (kể cả dòng chỉ có thẻ rỗng, ký tự vô hình) thì cắt; đây là chặn lỡ tay và mẹo thường gặp, không chặn được
  người cố ý kéo dài thư bằng chữ thật: Gmail cắt thư
  dài hơn khoảng 102 KB và giấu phần sau, tức giấu thông tin người gửi và các cách từ chối mà luật bắt phải có.
- **Bản tin — thư bị trả lại:** event của module `mail` không mang địa chỉ, nên tra người nhận từ dòng giao thư trong `dedupe_key`. Chỉ `hard`
  mới đưa địa chỉ vào danh sách không gửi. Số "đã gửi" là số thư đã trao cho module `mail`; thư ra sao xem ở nhật ký của module đó.

### Căn cứ pháp lý (do AI rà 22/12/2026)

Nguồn đã đọc (chữ gốc của các điều dẫn trong bảng), đều là bản Công báo:
[Luật 91/2025/QH15](https://congbao.chinhphu.vn/van-ban/luat-so-91-2025-qh15-45578.htm),
[Luật 116/2025/QH15](https://congbaocdn.chinhphu.vn/180507251028987904/2026/1/23/116signed-1769163678477753319408.pdf),
[NĐ 330/2026](https://congbaocdn.chinhphu.vn/180507251028987904/2026/9/4/470339-1787824085_v1_1788483945_signed.pdf),
[NĐ 333/2026](https://congbaocdn.chinhphu.vn/180507251028987904/2026/9/4/470335-1787890927_v1_1788486330_signed.pdf),
[NĐ 91/2020](https://congbaocdn.chinhphu.vn/CongBaoCP/VanBan/2020/8/31908/32282-1-2020837-83891-2020-nd-cp.pdf),
[NĐ 356/2025](https://congbaocdn.chinhphu.vn/180507251028987904/2026/1/17/356signed-1768638052103952849513.pdf), NĐ 147/2024
([phần 1](https://congbaocdn.chinhphu.vn/CongBaoCP/VanBan/2024/11/43155/52693-1-20241261-1262147-2024-nd-cp.pdf),
[phần 2](https://congbaocdn.chinhphu.vn/CongBaoCP/VanBan/2024/11/43155/52696-1-20241263-1264147-2024-nd-cp.pdf)), Luật Quảng cáo
([bản hợp nhất 2025](https://congbaocdn.chinhphu.vn/CongBaoCP/VanBan/2025/8/45976/58538-1-20251243-124488-vbhn-vpqh.pdf) và
[Luật 75/2025/QH15](https://congbaocdn.chinhphu.vn/CongBaoCP/VanBan/2025/6/45566/57708-1-2025967-96875-2025-qh15.pdf)). NĐ 91/2020,
NĐ 356/2025, NĐ 147/2024, Luật Quảng cáo lúc đầu đọc từ bản đăng lại; đã đối chiếu lại với Công báo: các điều dẫn dưới đây khớp.

[NĐ 116/2026](https://congbaocdn.chinhphu.vn/180507251028987904/2026/4/20/469315-1776647256_v1_1776647889_signed.pdf) (hiệu lực
08/4/2026) đã sửa NĐ 147/2024 nhưng không chạm các điều dẫn dưới đây. [NĐ 174/2026](https://congbaocdn.chinhphu.vn/180507251028987904/2026/6/5/469616-1780456267_v1_1780620736_signed.pdf) Điều 94 (01/7/2026) cũng
phạt mạng xã hội không gỡ theo yêu cầu 30–50 triệu (mức tổ chức). **Mức phạt ghi trong bảng là mức
cho cá nhân; tổ chức chịu gấp đôi** (NĐ 330/2026 Điều 7 khoản 1, áp cho Điều 29 và 37).

**Đang chờ thay đổi (rà lại 22/12/2026, lúc đưa `engage` lên `main`): cả hai dự thảo CHƯA thấy ban hành, code không phải đổi.** Đã dò tên
mọi nghị định trên Công báo (tới số 438/2026) và trang văn bản của Chính phủ (tới số 447/2026, ký 18/12/2026); riêng tên các
số 408, 446 chưa thấy ở hai nơi này. Rà lại khi có tin ban hành:

- [NĐ 444/2026](https://datafiles.chinhphu.vn/cpp/files/vbpq/2026/12/444_2026_ndcp_17122026-signed.signed.pdf) (ký 17/12/2026, hiệu lực 01/02/2027; do AI rà 26/12/2026, đọc bản ký dạng ảnh) KHÔNG phải một trong hai bản
  thay thế đang chờ: nó quy định xử phạt trong thương mại, hàng giả, hàng cấm, bảo vệ người tiêu dùng, thay NĐ 98/2020 và NĐ 24/2025 (Điều 90). Chạm `engage` ở mức phạt, không thêm việc phải làm: Điều 53 khoản 1
  phạt 50–70 triệu bên vận hành nền tảng số liên hệ giới thiệu hàng trái ý người tiêu dùng (điểm g: đã có đồng ý trước và dừng ngay khi từ chối), và ngăn hiện hay hiện không trung thực phản hồi về sản phẩm, trừ
  phản hồi trái luật hay trái đạo đức (điểm c). Vì vậy cửa hàng cho bình luận về hàng của mình thì không được ẩn chỉ vì chê.

- [Dự thảo thay NĐ 91/2020](https://bocongan.gov.vn/media/bca-media/library-20260909084715-c3d4dec4-0f78-459d-96de-3293d10b69b5-4-ban-so-sanh-du-thao.docx)
  (Bộ Công an lấy ý kiến 9/2026, bản so sánh): với thư quảng cáo vẫn giữ trần 3 thư / 24 giờ, đồng ý trước, dừng ngay khi bị từ chối
  (Điều 27). Thay đổi chính nằm ở tin nhắn, cuộc gọi, tên định danh, ứng dụng nhắn tin: module không làm các kênh đó.
- [Dự thảo sửa NĐ 147/2024](https://static3.luatvietnam.vn/uploaded/others/2026/07/25/1-du-thao-nghi-dinh_2507075232.pdf) (Bộ VHTTDL lấy ý
  kiến 7/2026): mạng xã hội phải bảo đảm người dưới 16 tuổi KHÔNG đăng, bình luận, chia sẻ, bày tỏ cảm xúc. Ban hành như vậy thì
  phần bình luận phải hỏi tuổi của tài khoản (core `privacy` giữ) và từ chối người dưới 16 tuổi: cần core cho hỏi bằng API ổn định.

Vì vậy nhãn quảng cáo, trần số thư, thời hạn lưu, hạn gỡ là hằng số có ngày hiệu lực đặt ở MỘT chỗ trong từng phần, không rải
trong code.

**1. Dữ liệu cá nhân** (form, người đăng ký, người bình luận)

| Văn bản, điều (hiệu lực) | Nội dung | Module phải làm |
| --- | --- | --- |
| Luật 91/2025/QH15 Điều 9, 11 (01/01/2026); NĐ 356/2025 Điều 6 (01/01/2026) | Đồng ý trước khi thu thập, tự nguyện, biết rõ loại dữ liệu, mục đích, bên kiểm soát, quyền; từng mục đích một; im lặng không phải đồng ý; không đặt sẵn mặc định đồng ý; phải lưu và chứng minh được ai, lúc nào, nội dung gì | Form thu dữ liệu cá nhân phải có ô đồng ý (`consent`), API không nhận giá trị mặc định; mỗi mục đích một ô, ô nhận bản tin tách khỏi ô xử lý yêu cầu và không bắt buộc; lưu nguyên văn chữ đồng ý (hay phiên bản của nó), thời điểm, nguồn cùng bài gửi / đăng ký |
| Luật 91/2025 Điều 3 khoản 2, 3; Điều 14 khoản 1 | Đúng mục đích; chỉ lưu trong thời gian phù hợp; hết mục đích thì xoá | Hạn lưu theo form (mặc định 365 ngày, bài spam 30 ngày), đăng ký chưa xác nhận 30 ngày; job xoá hẳn; khai `RetentionPolicy`; event / log / webhook chỉ mang ID, không mang câu trả lời, email |
| Luật 91/2025 Điều 4, 10, 14; NĐ 356/2025 Điều 5 | Quyền xem, sửa, xoá, rút đồng ý; phản hồi trong 02 ngày làm việc; thực hiện: rút 15 ngày, xem / sửa / cung cấp 10 ngày, xoá 20 ngày (phải nhờ bên xử lý, bên thứ ba: 20 / 15 / 30), gia hạn được một lần | Form và bản tin có lệnh xuất (`.export`) và xoá (`.delete`) theo email; mọi phần nối `PersonalData` + `USER_DELETED` cho người có tài khoản, cả khi module tắt. Sổ yêu cầu và đếm hạn dùng module `privacy` của core |
| Luật 91/2025 Điều 24; NĐ 330/2026 Điều 60 (19/8/2026) | Người đại diện thực hiện quyền thay trẻ (Luật); nghị định phạt khi không xác minh tuổi, khi trẻ dưới 7 tuổi không có người đại diện đồng ý, từ đủ 7 tuổi không có cả trẻ và người đại diện đồng ý | Form không có kiểu trường ngày sinh / giấy tờ trẻ em làm sẵn; tài liệu nhắc khách không lập form nhắm tới trẻ em. Tuổi của tài khoản do core `privacy` giữ |

[NĐ 392/2026](https://congbaocdn.chinhphu.vn/180507251028987904/2026/10/30/470847-1793260356_v1_1793322377_signed.pdf) (hiệu lực
15/11/2026) sửa NĐ 356/2025 nhưng không chạm Điều 5, 6 (đã đọc bản Công báo: chỉ sửa Điều 17–20, 25, 26).

**2. Bản tin và thư quảng cáo**

Mọi đợt gửi được coi là THƯ QUẢNG CÁO: NĐ 91/2020 định nghĩa cả thư giới thiệu sản phẩm, dịch vụ không sinh lợi và giới
thiệu tổ chức kinh doanh (Điều 3), chỉ trừ tin thời sự, chính sách xã hội… mà máy không tự nhận ra được. Không có công tắc "đây không phải quảng cáo". Thư xác nhận đăng ký và thư xác nhận huỷ không phải
quảng cáo nên KHÔNG được chứa nội dung quảng bá.

| Văn bản, điều (hiệu lực) | Nội dung | Module phải làm |
| --- | --- | --- |
| Luật Quảng cáo 16/2012/QH13 Điều 24 khoản 1 (01/01/2013; Luật 75/2025/QH15 không sửa điều này); NĐ 91/2020 Điều 11 khoản 2, 4 (01/10/2020) | Chỉ gửi khi người nhận đồng ý trước, rõ ràng (khai và xác nhận vào mẫu đăng ký) | Xác nhận hai bước, không tắt được với đăng ký công khai; chưa bấm xác nhận thì không nhận gì. Nhập danh sách bắt buộc ghi nguồn đồng ý. Kiểm lại trạng thái ngay trước từng thư |
| NĐ 91/2020 Điều 17, 18 | Chủ đề đúng nội dung; nhãn `[QC]` hoặc `[AD]` ở vị trí đầu tiên của chủ đề | Tự thêm `[QC]` (thư tiếng Việt) / `[AD]` khi gửi, người soạn không bỏ được |
| NĐ 91/2020 Điều 19 | Tên, điện thoại, email, địa chỉ, website, mạng xã hội (nếu có) của người quảng cáo, đặt liền trước phần từ chối | Cài đặt theo khách cho các mục này; thiếu thì không cho gửi / hẹn giờ; chân thư do máy chủ dựng |
| NĐ 91/2020 Điều 20 khoản 1, 2 | Cuối thư nêu rõ quyền từ chối mọi quảng cáo; từ chối được qua website, email VÀ điện thoại | Chân thư có link huỷ một chạm, email và số điện thoại nhận từ chối; header `List-Unsubscribe` + `List-Unsubscribe-Post`; người quản trị huỷ hộ được khi nhận qua email / điện thoại |
| NĐ 91/2020 Điều 13 khoản 4; Điều 20 khoản 3, 4 | Dừng gửi ngay; gửi xác nhận đã nhận yêu cầu (giờ nhận, giờ ngừng), đúng một lần, không kèm quảng cáo | Huỷ có hiệu lực ngay trong transaction, kể cả với đợt đang gửi; một thư xác nhận huỷ (`dedupe_key`) |
| NĐ 91/2020 Điều 13 khoản 5 | Tối đa 03 thư quảng cáo tới một địa chỉ trong 24 giờ | Đếm theo địa chỉ, mọi danh sách, trong 24 giờ TRƯỢT tính từ `engage_newsletter_delivery` (không dùng `limits.rs`: khung cố định có thể lọt gấp đôi); quá thì hoãn thư đó; có test gửi đồng thời |
| NĐ 91/2020 Điều 11 khoản 3, 7 | Lưu thông tin đăng ký, từ chối, xác nhận từ chối ít nhất 01 năm, tra cứu được | Nhật ký đồng ý chỉ thêm, giữ 24 tháng sau lần đổi cuối. Người yêu cầu xoá dữ liệu: xoá email, tên (lần sửa duy nhất được phép trên nhật ký), giữ HMAC của email và các mốc giờ tới hết hạn, và BÁO cho họ biết phần giữ lại cùng thời hạn (Luật 91/2025 Điều 14 khoản 5) |
| NĐ 330/2026 Điều 37 | Phạt: gửi khi chưa đồng ý, nhãn sai 10–20 triệu; không nhãn, không lưu bằng chứng 20–30; quá 3 thư / 24 giờ, không xác nhận từ chối, không có cách kiểm sự đồng ý trước 30–50; thiếu hình thức từ chối 70–80; không có hệ thống nhận từ chối 80–90 | Các mục trên là điều kiện chặn gửi, không phải cảnh báo |

Khung 07–22 giờ của Điều 13 khoản 6 chỉ áp cho tin nhắn, không áp cho email.

**3. Bình luận công khai**

| Văn bản, điều (hiệu lực) | Nội dung | Module phải làm |
| --- | --- | --- |
| Luật 116/2025/QH15 Điều 25 khoản 2 điểm a (01/7/2026); NĐ 333/2026 Điều 16 khoản 2 điểm b, d (19/8/2026) — áp cho mọi doanh nghiệp cung cấp dịch vụ trên mạng; NĐ 147/2024 Điều 27 khoản 3 điểm b (25/12/2024) — mạng xã hội trong nước | Xác thực tài khoản bằng số di động Việt Nam (không có thì số định danh cá nhân hay định danh điện tử hợp pháp); chỉ tài khoản đã xác thực được đăng tải, chia sẻ, dùng tính năng tương tác, bình luận | Chỉ tài khoản đăng nhập và đã tự xác thực số di động Việt Nam (`+84`) được bình luận, trả lời; người không có số Việt Nam tạm thời chưa bình luận được. Phạt không xác thực: 30–50 triệu (NĐ 330/2026 Điều 29 khoản 1). KHÔNG có bình luận của khách không tài khoản (khác bản vẽ). Ai cũng báo vi phạm được |
| NĐ 147/2024 Điều 3 khoản 21, 25; Điều 24 khoản 2; Điều 25 khoản 4 | Trang nội bộ của doanh nghiệp không phải xin phép; nhưng nếu cung cấp dịch vụ mạng xã hội (hệ thống cho người dùng trao đổi, chia sẻ thông tin với nhau) thì phải đủ điều kiện, có giấy phép / xác nhận thông báo | Website có bình luận dưới bài có phải "mạng xã hội" không thì nghị định không nói rõ; module làm theo hướng chặt về kỹ thuật. Thủ tục giấy phép là việc của khách: phần bình luận tắt sẵn, mô tả công tắc nêu trách nhiệm |
| Luật 116/2025 Điều 25 khoản 2 điểm b; NĐ 333/2026 Điều 16 khoản 4 điểm b; NĐ 147/2024 Điều 24 khoản 4, Điều 35 khoản 5, 6, 8; NĐ 330/2026 Điều 29 | Gỡ chậm nhất 24 giờ từ khi cơ quan có thẩm quyền yêu cầu, 06 giờ khi khẩn cấp đe doạ an ninh quốc gia; riêng mạng xã hội: 24 giờ từ khi tự phát hiện, 48 giờ từ khi người dùng khiếu nại (module áp cho mọi website). Phạt 50–70 triệu | Báo vi phạm và yêu cầu gỡ có nguồn (cơ quan, người dùng, tự phát hiện), giờ nhận, hạn tính sẵn; hàng việc xếp theo hạn; gỡ có hiệu lực ngay ở endpoint công khai (không chờ cache quá một thời hạn CDN); lưu ai gỡ, lúc nào, căn cứ |
| NĐ 333/2026 Điều 16 khoản 4 điểm d, đ, e (19/8/2026; mới và chặt hơn NĐ 147/2024 Điều 35 khoản 7) | Đăng vi phạm từ 03 lần / 30 ngày: hạn chế hiển thị hay khoá tạm tối đa 60 ngày; từ 10 lần / 90 ngày: tối đa 180 ngày; khoá vô thời hạn khi xâm phạm an ninh quốc gia, đã khoá tạm từ 03 lần theo yêu cầu cơ quan mà còn vi phạm, hay có căn cứ tài khoản tiếp tục làm công cụ vi phạm; mạng xã hội phải khoá trong 24 giờ từ khi có yêu cầu hoặc tự phát hiện, khoá tạm ít nhất 07 ngày (NĐ 147/2024); được xem xét khôi phục | Đếm số lần bị gỡ vì vi phạm pháp luật theo tài khoản; tới ngưỡng thì đề nghị chặn kèm thời hạn trần, người duyệt quyết; chặn có hạn hay vô thời hạn, bỏ chặn được, ghi lý do. Chặn chỉ trong phạm vi bình luận, khoá cả tài khoản là việc của `auth` |
| Luật 116/2025 Điều 25 khoản 2 điểm a; NĐ 333/2026 Điều 16 khoản 3 | Cung cấp thông tin người dùng cho lực lượng chuyên trách trong 24 giờ, 03 giờ khi khẩn cấp | Người có quyền tra được mọi bình luận của một tài khoản, kể cả đã gỡ; thông tin tài khoản và nhật ký IP lấy từ `auth`, `audit` của core |
| Luật 116/2025 Điều 25 khoản 2 điểm b, d; NĐ 333/2026 Điều 16 khoản 6, Điều 20 khoản 3 (19/8/2026); NĐ 147/2024 Điều 27 khoản 2 điểm b | Lưu nhật ký (tài khoản, giờ, IP, xử lý thông tin được đăng) ít nhất 12 tháng; mạng xã hội 02 năm | Bản gốc bình luận đã gỡ và nhật ký duyệt giữ 24 tháng rồi xoá, chỉ người có quyền xem. IP và cổng nguồn đi theo event sang nhật ký `audit` của core, module không lưu IP thô. `audit` mặc định giữ 12 tháng: máy chủ có khách bật bình luận phải đặt `AUTOXIDE_AUDIT_RETENTION_MONTHS=24` trở lên |

- **Biết tài khoản đã xác thực số điện thoại bằng cách nào:** hỏi `AccountVerification` của core lúc viết, không giữ cờ hay số. Chỉ tính khi chủ
  tài khoản tự nhập mã (không tính quản trị viên đặt hộ) và số là di động Việt Nam (`+84`). Máy chủ phải nối nhà cung cấp SMS thì bình luận mới dùng
  được.

## Module `catalog`

Do phiên thiết kế `catalog` chốt 23/12/2026, chủ dự án đã duyệt mở module.

### Ranh giới

| Thuộc `catalog` | Thuộc module khác |
| --- | --- |
| Sản phẩm, biến thể, SKU, mã vạch, danh mục, thương hiệu, thuộc tính, bộ sưu tập, giá niêm yết, giá so sánh, giá riêng của cửa hàng, nhãn nhóm thuế | Số tồn, giữ hàng, giá vốn, lô / serial cụ thể: `inventory`. Mã giảm giá, flash sale, giá sau giảm: `promotions`. Giỏ, đơn, bản chụp giá lúc mua, đánh giá: `orders`. Người bán, duyệt gian hàng, phí: `marketplace`. Tính thuế: `finance` |

- **Chiều gọi một chiều:** module trên hỏi `catalog`, `catalog` không hỏi ngược. Website cần tồn hay giá giảm của một trang sản phẩm thì hỏi
  module đó theo lô ID biến thể. Danh sách phải LỌC hay SẮP theo tồn / giá giảm thì khi mở module đó mới làm: nó phát event, `catalog` giữ
  cột dẫn xuất; không gọi module khác trong lúc trả danh sách công khai.
- **`catalog::api::Catalog`** nhận tối đa 500 ID mỗi lần, số câu truy vấn không theo số ID: `variants` (biến thể kèm sản phẩm, mọi trạng thái, cờ
  `sellable`), `variants_by_code` (SKU hay mã vạch, cho quầy; trả hai khi SKU của hàng này là mã vạch của hàng kia, quầy hỏi lại), `list_prices` (giá người mua trả cho biến thể tại một nút, lúc hỏi), `products` (danh mục kèm mọi
  danh mục cha, thương hiệu: cho điều kiện khuyến mại), `bundle_components` (món trong combo, cho kho), `public_pages` và `linkable_pages` (link tới trang của hàng hoá, cho menu; hàm sau là hàm duy nhất xét quyền của người gọi). `list_prices` nhận nút bán và bảng giá của người mua. Dữ liệu trả ra dẫn tới ghi (đặt hàng) nên đọc bản mới nhất.
- `orders` phải CHÉP tên, SKU, giá, nhãn thuế vào đơn: sản phẩm đã bán không xoá được nhưng tên, giá, SKU của nó vẫn đổi được.
- `catalog` cần `content` chạy (như `menus`, `engage`): website theo `site` / tên miền tra qua `content::api::Content::site`, khách khai website một chỗ.

### Dữ liệu

- **Sản phẩm là một khối, một phiên bản:** bản dịch, tuỳ chọn, biến thể, giá, danh mục, ảnh đi cùng `updated_at` của sản phẩm. Hai người sửa hai biến thể của
  cùng sản phẩm cùng lúc thì người sau nhận 412. Đổi lại: không có trạng thái nửa chừng, và điều kiện bán kiểm được trong đúng transaction làm hỏng nó.
- **Không có bản nháp của sản phẩm đang bán:** sửa là hiện ngay (khác `content`). Giá, tồn thay đổi hằng giờ, hai bản lệch nhau nguy hiểm hơn. Mở / ngừng bán là
  quyền riêng `catalog.publish`; sửa cần `catalog.write`; đặt giá cần `catalog.prices.write`.
- **Trạng thái:** `draft` → `active` ⇄ `inactive`. Mở bán đòi đủ điều kiện, thiếu gì báo hết một lần (409 `catalog.not_ready`). Sản phẩm đang bán không sửa được thành
  không đủ điều kiện (cùng mã lỗi): ngừng bán trước. Đang bán mà đã thiếu từ trước (khách đổi tiền tệ bán, luật mới có hiệu lực) thì sửa dần được, chỉ từ chối lệnh làm
  thiếu thêm; mở bán lại thì đòi đủ. Điều kiện theo luật (mục dưới) nằm ở đúng chỗ này.
- **Xoá:** chỉ xoá được sản phẩm CHƯA TỪNG mở bán, và biến thể của nó (409 `catalog.was_on_sale`): luật bắt giữ thông tin hàng đã đăng (dưới đây). Đã từng bán thì ngừng bán, tắt biến thể;
  cần lấy lại SKU thì đổi SKU của nó. Xoá sản phẩm là vào thùng rác của core (30 ngày), nhả SKU, mã vạch, slug; khôi phục mà đã bị lấy thì 409.
  Biến thể, danh mục, thương hiệu xoá là xoá hẳn: còn danh mục con, thương hiệu còn sản phẩm thì 409.
- **Loại:** `physical`, `digital`, `service`, `bundle` (combo, mục dưới).
- **Tuỳ chọn** (màu, cỡ…) khai ở sản phẩm: tối đa 3, mỗi tuỳ chọn 100 giá trị, mã ổn định + tên theo ngôn ngữ; lưu JSON (tối đa 32 KB, ngôn ngữ phải đang bật) vì luôn đọc / ghi nguyên khối. Mỗi biến thể một giá trị cho
  mỗi tuỳ chọn, hai biến thể không trùng tổ hợp (index duy nhất). Thêm tuỳ chọn: biến thể có sẵn nhận giá trị đầu. Tối đa 100 biến thể.
- **SKU** duy nhất trong cả khách (không theo nút), không phân biệt hoa thường; bỏ trống thì tự sinh. Lên sàn nhiều người bán thì xét lại: hai người bán có thể trùng SKU.
  **Mã vạch** tuỳ chọn, duy nhất trong khách; toàn số dài 8, 12, 13, 14 thì phải đúng số kiểm tra GTIN.
- **Gộp khách nối được cây sâu hơn 5 cấp:** đọc vẫn đủ (trang, lọc, quy tắc bán), chỉ không thêm hay dời xuống sâu hơn được nữa.
- **Danh mục** có tên theo ngôn ngữ, sâu tối đa 5 cấp, có thứ tự và cờ hiện / ẩn: danh mục ẩn thì mọi thứ dưới nó cũng không có trang. Khác `content` (ẩn chuyên mục chưa có bài): danh mục
  trống vẫn hiện, vì cửa hàng dựng cây trước.
- **Cửa hàng không đọc được hàng NHÁP của nút trên bằng đường nào**, kể cả hỏi giá, đặt giá riêng, nêu nó ở gợi ý hay bộ sưu tập của nút mình (báo như không có): chỉ từ lần mở bán đầu.
- **Phạm vi:** danh mục, thương hiệu, sản phẩm mang `org_id`, cùng luật `content`: sản phẩm ở nút X dùng danh mục / thương hiệu của X hay nút trên; website thấy nút mình và nút trên; ngoài phạm vi 404.
  Nút xét cả lúc ĐỌC: dời một nhánh trong cây thì sản phẩm của nó còn trỏ tới thương hiệu, danh mục, thuộc tính của nhánh cũ, nhưng website thôi hiện chúng (sản phẩm vẫn bán); dời về thì hiện lại.
- Dữ liệu về người: người tạo sản phẩm (`created_by`, từ K10, cho quyền `_own`) và `deleted_by` của thùng rác; tài khoản bị xoá thì bỏ dấu. Danh mục, thương hiệu không giữ người tạo.
- **Ngôn ngữ:** `APP_CATALOG_LOCALES`, `APP_CATALOG_DEFAULT_LOCALE`, cài đặt khách `catalog.locales`, `catalog.default_locale` (như `menus`), rồi bỏ ngôn ngữ website không phục vụ.

### Thuộc tính và bộ lọc

- **Mã và kiểu không đổi được.** Giá trị của sản phẩm, địa chỉ lọc của website, tuỳ chọn cùng mã, và quy tắc theo luật (K2) đều dựa vào mã. Sai thì xoá đi tạo lại khi chưa sản phẩm nào dùng.
  Lựa chọn cũng nêu bằng mã; đổi tên lựa chọn không đụng sản phẩm. Còn sản phẩm dùng (kể cả bản nháp) thì không xoá được thuộc tính, không bỏ được lựa chọn; sản phẩm trong thùng rác không tính.
- **Kiểu:** `text` (theo ngôn ngữ, 2.000 ký tự), `number` (dưới 1 tỉ, 6 chữ số lẻ, đơn vị theo ngôn ngữ), `boolean`, `date`, `choice`, `choices`. Lọc được: mọi kiểu trừ `text`, `date`, và phải `visible`
  (lọc được là đoán ra giá trị). Tối đa 500 lựa chọn, 64 KB; mỗi sản phẩm hay biến thể 100 thuộc tính, cả sản phẩm 256 KB và 10.000 dòng chỉ mục lọc.
- **Mã duy nhất trong một nút, không phải cả khách:** tạo mới mà nút trên đã có thì 409, nhưng gộp hai khách cùng khai `xuat-xu` vẫn được (mã không đổi được nên không "đổi ở một bên trước" như slug). Khi đó mã
  chỉ thuộc tính của nút gần nhất; cái kia nêu bằng ID. Hai nhánh anh em cũng khai trùng mã được. Website gộp các định nghĩa công khai cùng mã, cùng kiểu, cùng đơn vị mà nó thấy thành một bộ lọc (tên lựa chọn đọc từ 10 định nghĩa gần nhất);
  khác kiểu thì chỉ theo cái gần nhất. Chọn ở MỘT hàm (`attributes::filter::offered`) cho cả danh sách lẫn bộ đếm.
- **Giá trị là một phần của khối sản phẩm:** một nhánh `Edit::Attributes`, cùng phiên bản. Giá trị riêng của biến thể THAY giá trị của sản phẩm cho biến thể đó. Sửa định nghĩa thì không đổi phiên bản sản
  phẩm, như đổi tên danh mục.
- **Lọc theo tuỳ chọn màu / cỡ bằng cách khai thuộc tính CÙNG MÃ:** website chỉ hiện bộ lọc mà người bán khai, tên và thứ tự lấy từ thuộc tính. Tuỳ chọn không khai thì không tự thành bộ lọc: mỗi sản phẩm tự
  đặt tên tuỳ chọn, tự hiện là ra rác. Giá trị tuỳ chọn không có trong danh sách lựa chọn thì không hiện để chọn.
- **Chỉ mục lọc `catalog_facet`:** một dòng cho mỗi giá trị của mỗi biến thể, ghi cùng transaction khi tạo, sửa (`ProductService::save`), khôi phục. Theo biến thể vì "đỏ, cỡ M" phải là một biến thể vừa đỏ vừa M.
  Mỗi dòng ghi NGUỒN (`source_id`: định nghĩa nào, hay tuỳ chọn), và bộ lọc chỉ đọc dòng của các định nghĩa công khai: cùng mã chưa phải là cùng một thứ. Tuỳ chọn cùng mã thay giá trị chung của sản phẩm (biến thể đỏ
  thì chỉ đỏ), nhưng giá trị riêng của biến thể thì cộng thêm (tuỳ chọn "đỏ đô" gắn thêm màu lọc "đỏ"). Ghi mọi thuộc tính và tuỳ chọn, kể cả thứ chưa cho lọc: bật / tắt lọc không phải tính lại sản phẩm nào. Đường ghi mới chạm biến thể hay thuộc tính mà không qua `ProductService` thì phải gọi `facets::sync`.
  Số lưu ở dạng 16 chữ số so được theo chữ, nên một cột đủ cho mọi kiểu. K3 (bộ sưu tập theo điều kiện) dùng lại `attributes::filter::matching`.
- **Đếm:** giá trị của một thuộc tính đếm với mọi điều kiện TRỪ điều kiện của chính nó (chọn thêm màu thứ hai là thêm hàng). Trần: 5.000 sản phẩm mới nhất của danh mục / thương hiệu / ô tìm đang xem (`capped`),
  30 thuộc tính, 100 giá trị, 8 thuộc tính lọc cùng lúc, 3 giây cho cả lượt đếm (quá thì trả bộ lọc không kèm số: `total` và `count` là `null`). Danh sách không cho `count=true` cùng `attributes`: tổng có ở
  `/public/product-filters`.
- **Số đo:** các yêu cầu thường ở mục "Sắp, lọc giá và tìm" dưới đây. Ca nặng nhất (đo 23/12/2026, trước khi có sắp theo giá, chưa đo lại; 30.000 sản phẩm): danh sách tám điều kiện, mỗi cái bốn giá trị, mất 1.141 ms trên PostgreSQL, 823 ms trên SQLite;
  bộ đếm với bốn điều kiện như vậy mất 1.529 ms trên PostgreSQL và quá 3 giây trên SQLite; với tám điều kiện thì quá 3 giây ở cả hai, trả bộ lọc không kèm số.
  Bộ đếm đi từ tập sản phẩm qua `catalog_facet_variant_unique` ở cả hai database, nên chi phí theo trần chứ không theo cỡ cửa hàng; giá trị hiếm đi từ `catalog_facet_value_idx`. PostgreSQL nhiều câu hơn vì mỗi câu
  có trần thời gian kèm một câu tra tiến trình.
- **PostgreSQL chưa từng `ANALYZE`** (database mới tinh vừa nạp nghìn sản phẩm, trước khi autovacuum chạy, khoảng một phút): điều kiện "đang bán" của danh sách công khai chọn kế hoạch nối lồng, rất chậm. Từ K6
  danh sách không lọc không còn bị; danh sách đang lọc và bộ đếm dừng ở 3 giây (danh sách: 503 `db.query_timeout`). Database chung đã có dữ liệu thì khách mới nhập 5.000 sản phẩm vẫn 17 ms mỗi câu. Nạp dữ liệu lớn lần đầu thì chạy `ANALYZE` ngay sau đó.
- **Giá trị giữ bản chép mã và kiểu** của thuộc tính (chúng không đổi được): tách khách thì thuộc tính ở nút trên mà hàng của nhánh dùng được chép sang; định nghĩa của một nhánh KHÁC (nút từng dời chỗ) thì ở lại, chỉ mục lọc vẫn dựng đúng, gộp về là dùng lại được. Giá trị như vậy (`known = false`) không hiện ở đâu.
- **Dữ liệu có từ trước m0011:** migration không dựng chỉ mục lọc cho tuỳ chọn của biến thể có sẵn (module chưa phát hành); database dùng thử nhánh này thì sửa sản phẩm một lần là có.
- **Quy tắc theo luật (K2)** nối với thuộc tính bằng mã: `ProductFull::attributes` (mã, kiểu, giá trị, của sản phẩm hay của biến thể nào) có sẵn trong `missing_for_sale`; chỉ `assemble_one` đọc, đọc theo lô thì để trống. Giá trị `known = false` không tính là có.

### Giá

- Số nguyên đơn vị nhỏ nhất + mã tiền tệ ISO 4217. Một dòng một biến thể một tiền tệ: giá niêm yết, đã gồm thuế hay chưa.
  Tiền tệ bán của khách: `catalog.currency` (`APP_CATALOG_CURRENCY`, mặc định `VND`). Trần 999.999.999.999.999: JSON giữ đúng số nguyên tới 2^53.
- **`tax_category` là nhãn trong bảng thuế của `modules_money`** (`vat.standard`, `vat.standard_reducible`, `vat.reduced`…; `GET /tax-categories` trả nhãn, mức hôm nay và mọi mức theo ngày). Máy chủ theo luật Việt Nam (`APP_CATALOG_LAW_PACK=vn`) chỉ nhận
  nhãn có trong bảng (422 `tax_category:unknown`); máy chủ `none` nhận chữ bất kỳ. Nhãn cũ đang lưu mà không có trong bảng thì giữ, sửa thứ khác vẫn được. Người bán tự chịu trách nhiệm chọn đúng nhãn: module không kiểm hàng có thuộc nhãn đó.
- **Hàng đang ghi `vat.standard` mà thuộc diện giảm thuế** (8% tới hết 31/12/2026) phải đổi sang `vat.standard_reducible`. KHÔNG có migration dữ liệu: mọi hàng 10% được giảm TRỪ hàng nêu theo mã sản phẩm ở Phụ lục I, II của NĐ 174/2025, mà hàng trong `catalog` không có mã đó, nên máy không biết hàng nào bị loại; đoán sai là khai
  sai thuế. Người quản trị lọc `GET /products?tax_category=vat.standard` (kèm danh mục), bỏ ra hàng bị loại, rồi `POST /tax-category-changes` (tối đa 100 hàng, được hết hoặc không gì cả; `from` để không đè nhãn người khác vừa sửa), hay sửa cột `tax_category` của file CSV. Từ 01/01/2027 hai nhãn cùng 10%.
- **Ngày để chọn mức thuế ở đây là HÔM NAY ở Việt Nam**, vì `catalog` chỉ hiện và so giá. `GET /unit-prices` nói rõ ngày đó (`tax_on`) và mức (`tax_rate`). Thuế thật của một lần bán theo ngày phát sinh (giao hàng; dịch vụ thu tiền trước thì lúc thu), do `orders` / `finance` chọn.
- **Mọi phép tính tiền gọi `modules_money`** (chủ dự án): cộng / trừ tiền, phần trăm, làm tròn, cộng thuế, giá theo đơn vị, chia combo. Module chỉ tự SO SÁNH hai số nguyên cùng tiền tệ. Quy đổi tiền tệ: chưa có chỗ nào cần.
- **Quyền giá giữ con số, không giữ món hàng:** người chỉ có `catalog.write` không đặt được giá mới, nhưng đổi được tên, SKU, cỡ của biến thể đang mang giá đó (hoán cỡ hai biến thể là hoán giá
  người mua thấy). Chặn riêng việc đổi cỡ không kín, vì đổi tên giá trị cũng ra kết quả ấy. Người có quyền ghi thấy được cả sản phẩm họ sửa, kể cả giá. Chờ chủ dự án nếu muốn chặt hơn.
- Giá VND mở bán được chỉ khi đã gồm thuế (mục pháp lý). Website cũng bỏ giá niêm yết VND chưa gồm thuế: khách đổi tiền tệ bán thì không hiện ra giá sai luật. Giá chưa thuế vẫn lưu được làm giá niêm yết. Riêng giá của một bảng giá thì chưa gồm thuế được (dưới).
- Giá mỗi biến thể có thể tới từ nhiều nguồn; người mua trả giá nào là hàm thuần của các giá đang có và LÚC HỎI (`price_plans/priority.rs`, một hàm, có test bảng).

#### Thứ tự ưu tiên

1. **Bảng giá của nhóm khách** chỉ thắng khi thấp hơn giá mọi người đang mua tại nút đó, so hai giá ĐÃ GỒM thuế (khác cách gồm thuế mà không biết thuế của hàng thì không so được nên bỏ). Người trong nhóm không bao giờ trả cao hơn
   người ngoài, và không ai trả cao hơn giá niêm yết đang hiện (Luật Giá Điều 29, bảng dưới).
2. **Nút gần nút bán hơn thắng:** cửa hàng, rồi chi nhánh, rồi cả khách. Kể cả khi cao hơn, và kể cả khi nút trên đang có đợt giảm: cửa hàng đã đặt giá riêng thì tự quyết giá của mình, nút trên muốn
   đè thì dừng giá đó (người có quyền ở nút trên dừng được giá của nút dưới).
3. Cùng nút: **giá tạm thời (có giờ kết thúc) thắng giá lâu dài**.
4. Cùng loại: **bắt đầu sau thắng**. Giá niêm yết là giá lâu dài ở nút của sản phẩm, tính từ lần đặt cuối (`applies_from`): sửa tay sau một giá hẹn giờ thì giá sửa tay thắng.

- **Giá niêm yết là điều kiện bán:** thiếu nó (hay nó là giá VND chưa gồm thuế) thì không bán, dù có giá riêng. Nhờ vậy điều kiện mở bán và danh sách công khai không phải biết các loại giá khác.
- **Website và `list_prices` cùng gọi `price_plans::resolve::prices_at`.** Website của một nút hỏi giá tại nút đó. Website của cả khách bán mỗi sản phẩm theo giá của nút sản phẩm đó, nên `orders` hỏi `list_prices`
  bằng `VariantInfo::org_id` trong trường hợp này. CDN giữ trang công khai không quá lúc giá đổi (`revalidate_for`), trừ trang đã nằm ở CDN từ trước khi giá được đặt: trễ tối đa
  `AUTOXIDE_HTTP_PUBLIC_CACHE_SECONDS` (mặc định 60). Website đọc bản sao của database nếu có, nên cũng có thể trễ bằng độ trễ của bản sao. `orders` luôn hỏi lại `list_prices` lúc đặt hàng.
- **Đúng giờ không nhờ job.** Giờ bắt đầu thì tính, giờ kết thúc thì không. Job `catalog.book_prices` chỉ ghi sổ, phát event, chốt giá gạch, và chép giá hẹn giờ của nút sản phẩm vào giá niêm yết; việc chép
  không đổi giá người mua trả. Mọi lệnh sửa sản phẩm, đổi giá cũng ghi sổ phần đã tới giờ trước khi làm việc của nó, nên job trễ không làm sai thứ tự sổ.
  Mỗi lệnh dùng MỘT giờ, đọc sau khi khoá sản phẩm; dừng hay đặt giá ngay sát một mốc thì có thể trễ bằng thời gian ghi (thường dưới một giây). Người cầm phiên bản đọc trước khi giá lên theo lịch nhận 412. Giá hẹn cho nút sản phẩm mà tới giờ không còn giá niêm yết thì bị huỷ.
- **Giá đặt riêng (`catalog_price_plan`) không thuộc khối sản phẩm:** cửa hàng đổi giá của mình không đổi phiên bản của sản phẩm chung. Giá niêm yết đổi (kể cả theo lịch) thì phiên bản đổi. Không sửa giá đã đặt:
  dừng rồi đặt giá khác. Hai giá tạm thời cùng chỗ không chồng giờ (409); mỗi chỗ tối đa 20 giá chưa kết thúc; hẹn xa nhất 5 năm.
- **Quyền:** `catalog.prices.write` ở nút giá ÁP DỤNG. Cửa hàng đặt giá của mình cho hàng chung mà không cần quyền gì trên sản phẩm; không đặt, không dừng được giá của nơi khác. Giá đã hẹn vẫn lên khi người hẹn mất
  quyền sau đó: người còn quyền dừng nó.
- **Đổi hàng loạt** (`POST /price-changes`, tối đa 500 biến thể, được hết hoặc không gì cả): số tiền mới, số tiền cộng / trừ, hay phần trăm cộng / trừ (`change_percent`, chuỗi `-10`, `7.5`, tối đa hai chữ số lẻ) vào giá LÂU DÀI đang áp dụng ở chỗ đó (đợt tạm thời đang chạy không tính, để không giảm chồng), và giữ cách gồm thuế của giá đó.
  Đợt hẹn trước cũng cộng vào giá lúc ĐẶT, không phải giá lúc bắt đầu.
  `expected_minor`: giá đã đổi từ lúc đọc thì không ghi gì.
- **Giá đổi theo phần trăm làm tròn một lần** tới bước gửi kèm (`round_to_minor`, vd 1000; bỏ trống là 1 đồng) theo `round_mode`: gần nhất (nửa lên, mặc định), xuống, lên. Làm tròn thành 0 thì từ chối (`rounds_to_zero`), trừ khi giảm đúng 100%: bước to hơn giá không được biến hàng thành cho không.
- **Sổ lịch sử (`catalog_price_history`) chỉ thêm:** một chỗ ghi (`ledger.rs`), không chỗ nào sửa hay xoá, cả khi xoá hẳn hàng chưa từng bán. Mỗi dòng: từ lúc nào, giá loại nào, ở nút nào, là bao nhiêu. Người đổi giá xem ở nhật ký
  của core, sổ không giữ dữ liệu về người. Giá đặt trước m0017 không có dòng mở đầu (chưa có bản phát hành nào).
- **Giá gạch** quyết ở một file (`price_plans/compare_at.rs`, hằng `TYPED`): không nhận số gõ tay; là giá người mua đã trả thật tại nút đó ngay trước khi đợt tạm thời bắt đầu. Lúc đó hàng chưa bán, biến thể tắt, hay giá không giảm thì
  không gạch. Hai đợt nối nhau thì giá trước của đợt sau là giá đợt đầu. Đổi giá niêm yết giữa đợt không đổi giá gạch. Với bảng giá, giá gạch là giá mọi người đang trả. Hạ giá niêm yết lâu dài thì không gạch. Đợt giảm bắt đầu lúc hàng chưa mua được (nháp, bị ẩn, combo thiếu món) thì không gạch, kể cả khi hàng trở lại trước lúc job ghi sổ. Chờ chủ dự án
  xác nhận; muốn cho gõ lại thì đổi hằng đó.
  Giá trả ngay trước đợt mà cao hơn giá lâu dài lúc đó thì không gạch (nâng giá tạm một phút rồi "giảm"), và không gạch ở nơi bán mà lúc đợt bắt đầu đang có giá riêng.
  - Còn hở: chưa đòi giá lâu dài phải áp dụng ít nhất bao lâu trước đợt. Chờ chủ dự án.
  - Giới hạn: cửa hàng được dời sang chi nhánh đang có đợt giảm thì tới hết đợt đó, website của nó gạch giá cũ của chi nhánh mới (người mua ở cửa hàng ấy chưa từng trả). Core không cho biết một nút dời chỗ lúc nào; tránh bằng cách dời ngoài đợt giảm, hay đặt giá riêng cho cửa hàng.
- **Bảng giá** (`catalog_price_list`): `catalog` giữ bảng và giá; ai được dùng bảng nào là việc của `customers`, bên gọi đưa `price_list_id` vào `list_prices` và tự chịu trách nhiệm người mua thuộc nhóm đó. Website công khai không bao giờ lộ
  giá của bảng. Bảng đã có giá thì không xoá được, chỉ tắt. Mỗi lần hỏi một bảng.
- **Giá sỉ chưa gồm thuế (VND):** đặt được cho một bảng giá (`tax_included: false` kèm `price_list_id`), vì giá đó không niêm yết công khai (suy luận từ Luật Giá Điều 29; website không bao giờ trả giá của bảng). Hàng phải có nhãn thuế, không thì 422 `no_tax_rate`. Khi hỏi giá, module cộng
  thuế của hôm nay rồi so với giá mọi người; mức thuế tăng mà nó thành cao hơn thì từ 0 giờ ngày đó (giờ Việt Nam) người trong nhóm trả giá mọi người: 92.000 chưa thuế thắng 100.000 khi thuế 8% (99.360), hết thắng khi 10% (101.200). Bỏ nhãn thuế thì nó thôi áp dụng, và không che giá khác của cùng bảng. Còn giá so được mà cao hơn giá mọi người thì vẫn thay giá khác của bảng (cửa hàng hay đợt tạm thời đã quyết), như giá đã gồm thuế: nhóm trả giá mọi người. Giá mọi người khác cách gồm thuế
  thì không gạch cạnh giá sỉ. `list_prices` trả giá chưa thuế kèm `tax_included = false`: `orders` tự cộng thuế theo ngày phát sinh, và phải kiểm lại không vượt giá niêm yết.
- **Tách / gộp khách:** giá riêng đi theo hàng, sổ và bảng giá đi theo nút. Nhánh tách ra thì giá nó đặt cho hàng chung ở lại cùng hàng đó. Job ghi sổ là việc của cả khách, ở lại khi tách, nên khách nhận xếp lại một job, job đó ghi bù rồi tự xếp lần sau.

### Combo và gợi ý mua kèm

- **Thành phần khai ở từng BIẾN THỂ của combo** (combo hai cỡ có hai bộ món), mỗi thứ là một biến thể của sản phẩm khác và số lượng (tối đa 20 món, mỗi món 1–1.000).
  Là một phần của khối sản phẩm combo: `Edit::Components`, cùng phiên bản. Món phải ở nút của combo hay nút trên nó, như danh mục; người đặt không cần đọc được nút trên, trừ hàng chưa từng mở bán: đặt nó mà không đọc được thì trả lời y như ID không có.
- **Gộp hai khách có thể ra combo chứa combo** (khách kia đã đổi loại hàng ở nút trên): món là combo thì tính như không bán được, combo ngoài không mua được tới khi thay món.
- **Combo không chứa combo:** kho chỉ phải trừ một tầng. Đặt món giữ khoá chia sẻ trên sản phẩm của món, đổi loại giữ khoá ghi, nên hai lệnh cùng lúc không lách được (có test đồng thời).
  Loại `bundle` không đổi được (vào hay ra) từ lần mở bán đầu: đơn và kho đã tính theo nó. Món đang nằm trong một combo, kể cả combo ở thùng rác, không thành combo được.
- **Món ngừng bán thì combo tự hết mua được, bán lại thì tự mở lại.** Còn mua được hay không TÍNH lúc đọc, không ghi sang combo, không có job. Trạng thái combo vẫn là `active`; nó rời danh sách, tìm kiếm, bộ đếm,
  sitemap, `VariantInfo::sellable` là `false`, trang của nó còn mở và ghi `sale_status: unavailable`. Không chặn lệnh ngừng bán món (nút trên phải ngừng được hàng chung dù combo của nhánh đang dùng), không tự ngừng
  bán combo (một lệnh sẽ phải sửa mọi combo của mọi nhánh, và không ai biết lúc nào mở lại). Trang quản trị xem trước ở `GET /catalog/bundles?product_id=…` và xem combo đang vướng ở `?unavailable=true`.
  Combo nhiều biến thể thì chỉ biến thể thiếu món không bán.
- **Mở bán đòi** mỗi biến thể đang bật có món và mọi món đang bán (`variants.components` trong 409 `catalog.not_ready`). Combo đang bán mà món đã ngừng từ trước thì vẫn sửa được phần khác.
- **Món đã mất (xoá hẳn, ở lại khách cũ sau lượt tách) thì giữ chỗ trống**, combo không bán được cho tới khi thay món. Bỏ dòng đi thì combo lặng lẽ thành combo ít món mà giá như cũ.
- **Hàng chưa từng mở bán không vào được combo từng mở bán** (422 `never_on_sale`), vì trang của combo đó công khai cả khi đang ngừng hay đang thiếu món. Trang đó cũng bỏ qua món là
  biến thể đang tắt, như trang của chính sản phẩm ấy.
- **Dời một nhánh trong cây tổ chức:** món không còn ở nút của combo hay nút trên thì tính như đã mất. Danh sách, trang và `VariantInfo::sellable` cùng nói không bán,
  kể cả ở website của cả khách (mục "Khi có dòng hỏng hay lệnh chen nhau"). Thay món hay dời về thì bán lại.
- Người đặt món của nút trên thấy lại SKU và tình trạng bán của món, dù không đọc được sản phẩm đó: họ cần biết món nào đang làm combo không bán được. Kể cả món nháp do người có quyền ở nút trên đặt vào combo của chi nhánh: đặt vào đó là cho chi nhánh biết món ấy. Tự họ thì không đặt, không dò được hàng nháp của nút trên.
- **Giá combo là giá niêm yết của chính nó.** Không cộng, không so với tổng giá các món, không hiện "tiết kiệm", không chia tiền trên giá đang hiện.
- **`Catalog::split_bundles`** chia số tiền ĐÃ THU của một dòng combo về từng món, cho hoá đơn nhiều thuế suất và trả lại một món. Trọng số là giá mọi người đang trả khi mua lẻ món đó tại nút bán, nhân số lượng; tổng các phần luôn bằng số đưa vào, số âm (hoàn tiền) là gương. Một món không có giá ở đó, hay mọi món giá 0,
  thì combo đó không có trong câu trả lời: không đoán. `orders` gọi lúc bán và giữ kết quả trong đơn, vì giá lẻ đổi. Suy luận: luật không nêu cách chia giá combo; theo giá lẻ là lựa chọn (cùng ví dụ chủ dự án duyệt).
- **`Catalog::bundle_components`** trả món theo lô ID biến thể (combo chưa có món thì danh sách rỗng, để kho không coi nó là hàng thường). Kho trừ theo món, combo không có tồn riêng. `orders` chép danh sách món vào đơn như
  chép tên, giá. Event `catalog.bundle_components_changed`.
- **Gợi ý mua kèm** (`Edit::Related`): hai danh sách chọn tay có thứ tự, `goes_with` (mua cùng) và `similar` (thay thế), tối đa 30 mỗi danh sách, một chiều. `GET /catalog/public/products/{slug}/related` chỉ trả hàng website đó
  đang bán ở ngôn ngữ đang xem; hàng ngừng bán ở lại danh sách và tự hiện lại. Tự gợi ý theo đơn hàng thì chờ `orders`.
- **Tách / gộp khách:** món và gợi ý đi theo sản phẩm mang chúng; cái trỏ tới hàng ở lại thì nằm yên và dùng lại được khi gộp về.
- File CSV: cột `kind` nhận `bundle`; món và gợi ý không có trong file.

### Hàng số (K9, m0022)

- **File bán không bao giờ công khai.** Mỗi phiên bản file là một bản ghi riêng `catalog.digital_file:<id dòng>` của module `files`: gắn xong là khoá (`RecordFiles::hide`) TRƯỚC khi ghi dòng nào trỏ tới nó. Từ đó core đóng địa chỉ công khai và link chia sẻ có từ trước,
  và từ chối mọi lệnh công khai hay chia sẻ (409 `files.file_withheld`), kể cả của người tải lên. File đang công khai thì từ chối nhận (422), không lặng lẽ đóng: người bán phải biết là ai cũng có thể đã tải. File đang có link chia sẻ thì lần gửi đầu đóng link và từ chối (`was_shared`), gửi lại thì nhận.
  Trước khi giữ file có xếp sẵn một job trễ một giờ: lệnh chết giữa chừng thì job trả file lại cho người tải lên.
- **Tên, ID, nội dung file chỉ ra ở endpoint và tool cần `catalog.digital.read`** (quyền riêng, tách khỏi `catalog.read`; ghi thì `catalog.digital.write`). Sản phẩm, danh sách, trang công khai chỉ có số file, tổng dung lượng, điều kiện tải; event có thêm ID và số phiên bản, không tên, không ID file;
  file CSV không có gì. Người có `catalog.write` mà không có quyền này không thêm, không xem được file bán. Bản chụp nào của sản phẩm (vd "bản đã đăng" của K11) cũng không được mang `ProductFull::digital`.
- **Thay file là thêm phiên bản**, bản cũ còn nguyên. Người mua được bản nào do `updates` của biến thể: `newer_versions` (mặc định: bản đã mua và mọi bản sau của cùng file) hay `bought_version` (chỉ bản đã mua). MỘT hàm quyết: `digital::allowed`. Đơn giữ điều kiện LÚC MUA, đổi sau không ảnh hưởng người đã mua.
- **Thôi bán** một file: người mua sau không có, người đã mua vẫn tải. **Thu hồi** một phiên bản (đưa nhầm, có mã độc): không ai tải được nữa, người đã mua nó được các bản sau của file đó dù điều kiện thế nào; không hoàn tác; agent phải chờ người duyệt. Chưa từng mở bán thì bỏ file là bỏ hẳn, file trả về người tải lên.
- **Số lượt (1–1.000) và hạn tải (1–3.650 ngày từ lúc trả tiền)** khai ở biến thể, bỏ trống là không giới hạn; trang công khai nói trước khi mua. `catalog` KHÔNG đếm và không biết ai đã mua: đó là việc của `orders`.
- **Cho `orders`** (`catalog::api`): lúc đơn đã trả tiền, chép `digital_goods` (điều kiện và ID các phiên bản) vào đơn; `digital_downloads` cho biết người mua tải được gì; `open_digital_file` mở luồng byte. Trước khi gọi, `orders` phải kiểm: đơn của người đó, đã trả tiền, chưa hoàn, còn hạn; và trừ lượt trong
  transaction của mình. `DigitalPurchase` lấy từ đơn đã lưu, không bao giờ từ request.
- **Mở bán đòi** mỗi biến thể đang bật có ít nhất một file (`variants.digital_files`). Hàng số không vào kho, không có lượng tịnh, không đòi nhãn. Sản phẩm từng bán file thì không đổi loại được nữa (409 `catalog.has_digital_files`).
- **Ai khác còn thấy file (do cách `files` hoạt động, module không chặn được):** người tải lên và người có `files.manage` vẫn xem, tải ở `/files`; bản xuất dữ liệu cá nhân của người tải lên có tên file; event `files.*` nêu tên hay ID file; ai tự gắn cùng file vào giấy tờ thì người có `catalog.documents.read` tải được.
  Cửa hàng nên giao việc tải file bán lên cho người được xem file đó, và không gửi event `files.*` ra ngoài.
- **Xoá bản nháp** (biến thể, sản phẩm chưa từng mở bán) có file thì chỉ cần quyền xoá như thường, không cần `catalog.digital.write`: người xoá không xem được gì, file trả về người tải lên, vẫn riêng tư.
- **Thu hồi file duy nhất của hàng đang bán** thì phải thêm bản đúng trước, hay ngừng bán (`catalog.publish`).
- **Giới hạn:** 20 file mỗi biến thể, 200 phiên bản mỗi file, 500 phiên bản mỗi biến thể kể cả đã thôi bán. File đang bán hay đã bán thì không ai xoá được ở `/files`, kể cả người tải lên và người có `files.manage` (409 `files.file_kept`, `RecordFiles::keep`). Phiên bản đã THU HỒI thì xoá được: có thể là mã độc hay dữ liệu đưa nhầm. File bị máy quét virus từ chối thì người mua không tải được (404 `catalog.digital_file_unavailable`, ghi log lỗi).
- **Tải về** (`digital/http.rs`): gửi luồng, không giữ cả file trong bộ nhớ, vì file bán có thể tới hàng GB. Nhận `Range` (206; ngoài file: 416) kèm `If-Range` theo `ETag` là SHA-256 của file, nên đứt giữa chừng thì tải tiếp được.
- **Tách / gộp khách:** dòng đi theo sản phẩm, core mang file theo bản ghi, vẫn khoá. Đơn hàng của khách cũ giữ ID dòng: đơn phải đi cùng nhánh thì người mua mới tải tiếp được (việc của `orders`).
- **Chưa làm:** đóng dấu người mua vào file, khoá bản quyền, khai file hàng loạt bằng CSV.

### Bộ sưu tập

- **Một bộ là chọn tay HOẶC theo điều kiện** (`rules` có hay không). Chọn tay: tối đa 500 sản phẩm, có thứ tự. Đổi sang điều kiện rồi đổi về thì danh sách chọn tay còn nguyên. Cần `catalog.manage`, như danh mục. Mỗi bộ một phiên
  bản, có chữ, slug, SEO và nhãn AI theo ngôn ngữ. Không có bản nháp: `visible = false`, hay hẹn giờ hiện.
- **Điều kiện:** danh mục (kể cả con, kể cả danh mục đang ẩn), thương hiệu, giá, hàng mới (mở bán LẦN ĐẦU trong N ngày, tối đa 365), thuộc tính (viết như tham số `attributes` của danh sách). Trong một loại là HOẶC, giữa các loại là VÀ.
  Giá và thuộc tính phải đúng ở CÙNG một biến thể ("đỏ, dưới 200.000" không khớp áo có cỡ đỏ giá 900.000 và cỡ xanh giá 100.000).
- **Điều kiện hỏng thì không khớp gì, không tự rộng ra:** danh mục / thương hiệu bị xoá, thuộc tính thôi cho lọc, khách đổi tiền tệ bán (khoảng giá giữ tiền tệ lúc đặt).
- **Sản phẩm của một bộ đọc bằng chính danh sách công khai** (`PublicService::page_in`), một cách làm duy nhất: giá là giá người mua trả tại website đó lúc hỏi (`catalog_price_span`), không có trần số sản phẩm phải xét. Bộ có điều kiện
  giá hay thuộc tính thì `price_from` là giá của biến thể rẻ nhất đạt điều kiện, như danh sách đang lọc.
- **Khung giờ và mọi điều kiện tính lúc hỏi**, không có job. CDN không giữ câu trả lời quá lúc một bộ tới giờ hiện / thôi hiện hay một giá trong trang đổi.
- **Thứ tự hiển thị:** chọn tay theo thứ tự người bán xếp, theo điều kiện thì mới mở bán trước; `sort=newest|price` dùng được ở cả hai loại. Cả hai đi với `order=desc` mặc định của `PageQuery`, nên bảng lưu `priority` lớn trước. Không cho `count=true`. Con trỏ trang mang số thứ tự trong cả danh sách chọn tay, nên ai
  giải mã nó biết có mấy mục đang không hiện; không biết là hàng nào. Chấp nhận.
- **Phạm vi:** như danh mục. Bộ ở nút X nêu sản phẩm, danh mục, thương hiệu, thuộc tính của X hay nút trên; của nhánh khác báo như không có. Website thấy bộ của nút mình và nút trên, trong bộ chỉ có hàng website đang bán.
- **Địa chỉ `/bo-suu-tap/<slug>`**, tiền tố ba tầng như ba loại kia (`catalog.collection_prefix`, `APP_CATALOG_COLLECTION_PREFIX`); đổi slug, đổi tiền tố thì chuyển hướng; có trong `resolve` và sitemap. Bộ chưa tới giờ hiện thì
  không địa chỉ nào nói ra nó; hết giờ thì 404 (có thể mở lại), xoá bộ đã từng hiện thì 410.
- **Tách / gộp khách:** bộ đi theo nút của nó. Hàng của nút trên ở lại thì giữ chỗ trong danh sách, hiện lại khi gộp về.
- Chưa có: ảnh của bộ (banner dùng `content`), ghim vài sản phẩm lên đầu bộ theo điều kiện.

### Sắp, lọc giá và tìm ở danh sách công khai

- **Một con số cho cả thứ tự, bộ lọc và giá hiện ra:** giá của biến thể RẺ NHẤT đạt mọi điều kiện đang lọc (thuộc tính, khoảng giá), ở website đó, lúc hỏi. Lọc "cỡ L, 100–200 nghìn" thì mọi `price_from` nằm trong khoảng và trang sắp đúng theo
  nó; cỡ S giá 50 nghìn của cùng sản phẩm không làm nó hiện "từ 50". Thuộc tính và giá phải đúng ở cùng một biến thể, như bộ sưu tập. Không lọc gì thì là giá thấp nhất của sản phẩm.
- **Giữ đúng khi tới giờ mà không có lệnh ghi:** mọi giá đã hẹn đều biết trước, nên `catalog_price_span` ghi sẵn cả tương lai, mỗi dòng một giá trong một khoảng `[starts_at, ends_at)`; câu hỏi lấy dòng chứa lúc hỏi. Dòng tính bằng chính hàm tính giá của
  website và ghi cùng transaction với lệnh đổi giá, trạng thái bán, biến thể (`price_spans::sync`). Job ghi sổ trễ không làm sai thứ tự. Test đòi từng dòng của bảng bằng hàm tính giá, ở mọi nút, mọi mốc, sau mọi loại lệnh ghi
  (`price_spans/tests/every_write.rs`), và trên lịch giá ngẫu nhiên qua API.
  Đã loại: cột "giá hiện tại" do job cập nhật (sai trong lúc job chưa chạy), tính giá lúc hỏi rồi sắp (phải đọc cả cửa hàng).
- **Theo nút:** sản phẩm có dòng ở nút của nó và ở mỗi nút dưới đang có giá riêng; website lấy dòng ở nút gần nhất. Hàng chục cửa hàng cùng đặt giá riêng cho hàng nhiều cỡ thì số dòng nhân lên theo số cửa hàng, và mỗi lần đổi giá đọc hết dòng của sản phẩm đó.
- **Giá đổi giữa hai trang:** trang sau tính theo giá MỚI. Sản phẩm vừa đổi giá có thể gặp hai lần hoặc không gặp; sản phẩm không đổi giá không bao giờ lặp hay sót. Con trỏ giữ giá và ID, không giữ giờ: giữ giờ thì con số hiện ra sẽ là giá cũ.
- **Trang có thể ngắn hơn `limit` mà vẫn còn trang sau** (khi lọc hàng nhiều biến thể khác giá): mỗi trang đọc tối đa 6 lượt.
- **Mới nhất** là lần ĐẦU mở bán, không phải lúc tạo; ngừng rồi bán lại không thành hàng mới. Bán chạy, điểm đánh giá: chờ `orders`.
- **Tìm:** bộ tìm của core (`autoxide_kernel::search`). Mỗi từ gõ phải là ĐẦU một từ trong tên, tóm tắt, thương hiệu, SKU, mã vạch hay từ đồng nghĩa; trước đây là chứa chuỗi bất kỳ trong tên và
  tóm tắt. SKU tìm được cả khi viết liền. Chỉ mã của biến thể đang bật. Có chữ tìm thì mặc định sắp theo mức khớp.
- **Từ đồng nghĩa** (`/catalog/synonyms`, tối đa 500 nhóm, mỗi nhóm 2–20 từ) là vốn từ chung của cả khách, cần `catalog.manage` ở nút gốc; tách khách thì chép theo. Ghép vào khoá tìm lúc ghi, nên câu tìm không chậm đi; sửa nhóm thì job tính lại các sản phẩm liên quan.
- **Job `catalog.refresh_lists`** tính lại khi đổi tên thương hiệu, từ đồng nghĩa, dời nút, tách / gộp. Chạy hai lượt: ngay, và sau 10 phút. Trên PostgreSQL, lệnh ghi sản phẩm đang dở lúc
  đổi từ đồng nghĩa còn dùng nhóm cũ mà lượt đầu chưa thấy sản phẩm đó (đã dựng lại được bằng test); lượt sau sửa. Đã loại: khoá ở đường ghi sản phẩm (mọi lệnh ghi của khách xếp hàng). Tới khi nó xong thì ô tìm, thứ tự và bộ lọc giá chưa theo kịp; giá của từng sản phẩm vẫn đúng.
- **Gợi ý khi gõ:** từ 2 chữ, tối đa 8 sản phẩm và 4 thương hiệu đang có hàng bán, trần 1 giây. Chưa gợi ý danh mục.
- **Cache:** danh sách sắp hay lọc theo giá và bộ đếm không được CDN giữ quá lần đổi giá tới ở website đó.
- **Chấp nhận:** gõ đúng SKU của một cỡ combo đang thiếu món, hay cỡ chưa có giá ở tiền tệ bán mới, vẫn ra sản phẩm (cỡ đó không hiện). Lựa chọn của thuộc tính lọc được là công khai: khi đếm quá giờ, bộ lọc trả cả lựa chọn chưa hàng nào đang bán dùng.
- **Dữ liệu có từ trước m0019:** migration ghi đủ, gồm giá đặt riêng đang chạy và đã hẹn, bằng chính hàm của `sync`; có test lùi về trước m0019 rồi nâng lại.

- **Số đo** (24/12/2026, core 0.5.0, bản debug, máy 4 nhân, 30.000 sản phẩm, 120.000 biến thể, một phần mười hàng có giá đặt riêng; ms cả request, số giữa của 3 lần, chênh nhau tới 2 lần giữa các lượt đo; PostgreSQL đã `ANALYZE`, SQLite chưa):

  | Request | PostgreSQL 16 | SQLite |
  | --- | --- | --- |
  | Mới nhất | 39 | 33 |
  | Giá tăng / giảm | 39 / 38 | 34 / 32 |
  | Giá tăng, website cửa hàng | 54 | 45 |
  | Khoảng giá, mới nhất / giá tăng | 43 / 62 | 36 / 48 |
  | Một màu, mới nhất / giá tăng | 179 / 199 | 50 / 81 |
  | Thuộc tính mọi hàng đều có, giá tăng | 71 | 254 |
  | Ba thuộc tính mà không hàng nào đạt, mới nhất / giá tăng | 44 / 36 | 221 / 253 |
  | Tìm từ phổ biến, theo mức khớp / giá tăng | 33 / 36 | 96 / 37 |
  | Tìm một SKU, theo mức khớp / giá tăng | 37 / 26 | 29 / 213 |
  | Gợi ý khi gõ, từ phổ biến / SKU | 33 / 44 | 101 / 29 |
  | Bộ đếm, không lọc / khoảng giá / ba thuộc tính | 569 / 527 / 462 | 829 / 805 / 1.067 |
  | Bộ sưu tập chọn tay (500 hàng), mặc định / giá tăng | 35 / 47 | 31 / 66 |
  | Bộ sưu tập theo màu và giá, mặc định / giá tăng | 136 / 157 | 54 / 78 |
  | Trang sản phẩm | 28 | 19 |

- **Vì sao viết truy vấn như vậy (đã xem `EXPLAIN`):** (1) "có biến thể bán được" hỏi một bảng (`price_spans::on_offer`) thay vì nối biến thể, giá, combo: PostgreSQL chưa có thống kê thì nối ba bảng theo từng cặp dòng. (2) Điều kiện combo ở dòng của biến thể không viết
  dạng HOẶC: PostgreSQL ước sai rồi đọc hết (580 ms so với 25 ms). (3) `catalog_price_span` KHÔNG có index theo giờ: SQLite chọn nhầm nó cho mọi câu (quá 3 giây so với 3–13 ms). (4) Câu dò theo sản phẩm viết `at_home <> false` để SQLite không lấy index sắp theo giá.
- **PostgreSQL chưa `ANALYZE`:** danh sách không lọc nay chạy được; danh sách đang lọc, tìm và bộ đếm vẫn quá giờ cho tới khi autovacuum chạy (khoảng một phút). Vẫn nên chạy `ANALYZE` ngay sau khi nạp dữ liệu lớn lần đầu.

### Lọc hàng còn / hết (m0029, 26/12/2026)

- `catalog` nghe `inventory.stock_out`, `inventory.stock_back`, `inventory.warehouse_changed` ("nếu có") và giữ hai bảng của mình: `catalog_stock` (kho × biến thể: còn hay hết), `catalog_stock_place` (kho đang bật không, phục vụ nơi nào). Không gọi, không đọc bảng của `inventory`: module đó dựa trên `catalog`.
  Event không theo thứ tự, có thể tới hai lần: giữ số thứ tự sổ kho và giờ của event cuối đã nghe, cũ hơn thì bỏ.
- **Danh sách của người bán** (`GET /products?stock=in_stock|out_of_stock`, tool `list_products`): chỉ tính kho đang bật ở các nút người đó có `catalog.read` (chỉ còn hay hết, không con số nào; số tồn cần `inventory.read`). "Hết" là từng có ở một kho mà nay không biến thể đang bật nào còn; hàng chưa từng vào kho, hàng số, dịch vụ, combo không ở bên nào.
- **Danh sách công khai** (`in_stock=true`, cả bộ lọc và số đếm): không đi cùng `count=true`; cùng luật "kho nào phục vụ nơi nào" với `inventory`; hàng số, dịch vụ luôn còn; combo còn khi món nào cũng còn, không xét số lượng của từng món. Đi cùng thuộc tính và khoảng giá thì CÙNG một biến thể phải đạt hết, nên giá hiện ra là giá của biến thể còn hàng.
- **Chỉ để lọc:** chậm hơn kho một nhịp, không biết kho của nút đang khoá, không tính hàng cho đặt trước. Trang sản phẩm vẫn hỏi `GET /inventory/public/availability`; lúc đặt thì `inventory` quyết.
- **Kho và hàng có từ trước m0029** (event cũ không được giao lại): `inventory` kể lại tình trạng lúc này bằng event riêng `inventory.state_restated` (`inventory/src/replay.rs`), mỗi event một lô 200 kho hay 200 dòng tồn. Không dùng lại `stock_out`, `stock_back`: không có gì vừa hết nên không ai được báo.
  Tự chạy cho mỗi khách ngay khi máy chủ bản mới lên, và một lượt nữa hôm sau (bảng `inventory_replay`): nâng kiểu cuốn chiếu thì tiến trình bản cũ còn sống có thể nhận mất event của lượt đầu mà không ai nghe. Muốn đúng ngay thì tắt hết bản cũ rồi gọi lại bằng tay. Khách nhận dữ liệu tách / gộp thì làm lại từ đầu. Người vận hành gọi lại bất kỳ lúc nào: `POST /inventory/replay`, tool `inventory.replay_stock`, cần `inventory.manage` ở nút gốc. Chạy lại vô hại: bên nghe so số thứ tự sổ kho, và giờ đổi cuối của kho (luôn tăng), cũ hơn thì bỏ.
  Vài phút đầu sau khi nâng, khách có nhiều hàng có thể thấy bộ lọc `in_stock` chưa đủ hàng.
  **Giới hạn:** gỡ module kho mà giữ `catalog` thì bộ lọc đứng yên ở số cuối đã nghe: khi đó website đừng dùng `in_stock`.
- Tách, gộp khách: theo nút của kho, như chính kho đó.
- Tin tới sau khi biến thể đã bị xoá hẳn thì bỏ: dòng tạo ra lúc đó không còn lệnh nào xoá. Hàng trong thùng rác vẫn nhận tin.

### Tra nhiều SKU một lần

`Catalog::variants_by_codes` (tối đa 500 mã), `POST /catalog/variants/lookup` và tool `lookup_variants` (tối đa 100 mã, quyền `catalog.read`): một câu truy vấn cho mọi mã, trả theo thứ tự hỏi. SKU không phân biệt hoa thường, mã vạch thì có. Mã của hàng ngoài phạm vi người gọi trả rỗng như mã không có.

### Tìm kiếm chung và số liệu tổng quan (m0027)

- **Tìm được:** hàng hoá theo tên mọi ngôn ngữ, SKU, mã vạch (kể cả của biến thể đã tắt); danh mục và thương hiệu theo tên. Mỗi từ gõ phải là đầu một từ, thứ tự nào
  cũng được. Mỗi dòng trả tên và một dòng phụ (SKU, hay slug); không giá, không gì mà danh sách không có.
- **Ai thấy gì:** đúng những dòng danh sách quản trị cho người đó thấy (`catalog.read`, theo nút), gồm bản nháp, hàng ngừng bán, danh mục ẩn; không gồm thùng rác.
- **Khoá riêng (`search_key`)** ở ba bảng, ghi cùng transaction với tên và mã, có chỉ mục tìm chữ trên cả hai database. Không dùng khoá tìm của website: khoá đó có cả tóm tắt, thương hiệu, từ đồng
  nghĩa và thiếu mã của biến thể đã tắt. Ô `q` của danh sách giữ cách khớp cũ (chuỗi liền, ở bất kỳ đâu), nên hai nơi có thể ra khác nhau khi gõ giữa từ hay nhiều từ rời.
  Gộp khách thì tính lại khoá của danh mục: danh mục hai bên cùng giữ có thể vừa nhận thêm tên ở ngôn ngữ của bên kia.
- **Khi nâng máy chủ:** dừng hết bản cũ rồi mới `migrate up`. Bản cũ chạy tiếp sau migration ghi hàng, danh mục, thương hiệu mà không ghi khoá, nên chúng không tìm ra được cho tới lần sửa sau.
- **Số liệu:** `catalog.sale_stopped`, `catalog.sale_at_risk` bằng số dòng `GET /sale-issues` với `state` tương ứng, `catalog.rules_to_review` bằng số dòng `GET /rules?review=true`, cho cùng người và cùng nút.

### Nhập / xuất file CSV

- **Nhập dùng khung nhập của core** (`POST /api/v1/kernel/imports`, BOM, `,` hay `;`, cả `.xlsx`), không viết bộ đọc file hay hàng đợi riêng.
  Trần dòng và dung lượng là của core (`AUTOXIDE_IMPORT_MAX_ROWS` 100.000, `…_MAX_BYTES` 20 MiB).
- **Ba importer:** `catalog.brands`, `catalog.categories` (cần `catalog.manage`), `catalog.products` (cần `catalog.write`; đổi hay đặt giá cần thêm
  `catalog.prices.write`). Nhập theo thứ tự đó. Người chỉ có quyền giá mà không có `catalog.write` không nhập được (chưa có importer riêng cho giá).
- **Mọi dòng ghi qua service của REST** trong transaction của lượt nhập: quyền ở nút, phạm vi, điều kiện bán, event như nhau; quyền xét lại lúc job
  chạy. Dòng chạm thứ của nhánh khác bị từ chối TRƯỚC mọi so sánh, kể cả khi không đổi gì (không thì đoán được giá).
- **Khớp:** sản phẩm theo SKU (khoá danh mục trùng giữa hai danh mục thì báo lỗi, không chọn bừa); SKU mới thì vào sản phẩm có cùng `slug` ở ngôn ngữ của dòng, không có thì tạo mới. Danh mục theo slug ở ngôn ngữ mặc
  định (cột `category`), thương hiệu theo slug. Đổi slug danh mục mặc định hay slug thương hiệu không làm được bằng file (đó là khoá).
- **Ô trống là giữ nguyên**, nên file không xoá được giá trị nào. Giá so sánh (`compare_at_price`) chỉ có trong file xuất, khi nhập bị BỎ QUA (người bán không tự gõ giá
  gạch); đổi giá bằng file thì file không giữ hộ giá gạch cũ. File không mở /
  ngừng bán, không đặt ảnh, không xoá biến thể, **không đổi địa chỉ (`slug`) đã có, lựa chọn của biến thể đã có, tên tuỳ chọn / giá trị đã có** (chúng lặp trên
  nhiều dòng; đổi được thì dòng sau đè dòng vừa sửa; thêm tên ở ngôn ngữ còn thiếu thì được): dòng đòi đổi bị báo lỗi. Giá trị tuỳ chọn mới đi cùng SKU mới; tuỳ chọn mới thì không
  (trừ sản phẩm mới).
- **Mỗi giá trị chỉ ghi ở một dòng của file xuất** (tên, mô tả theo ngôn ngữ; thương hiệu, danh mục, nhãn thuế của sản phẩm; mã vạch, cân, cỡ của
  biến thể; giá theo tiền tệ; cha, thứ tự, ẩn / hiện của danh mục): sửa một ô là đổi đúng thứ đó. File tự viết có hai dòng nói khác nhau về cùng một
  thứ thì dòng dưới thắng.
- **`If-Match`:** file sản phẩm có cột `version`. Dòng làm đổi một sản phẩm đã bị người khác sửa sau lúc xuất (kể cả sau lúc gửi file, trước khi job
  chạy) bị từ chối (`stale`); bỏ trống cột là ghi đè. Job chạy lại sau sự cố có thể báo `stale` thừa cho dòng sau của sản phẩm nó đã ghi: xuất lại
  rồi nhập phần còn lỗi. Danh mục, thương hiệu không có cột phiên bản: file ghi đè.
- **Chạy thử** ghi thật từng dòng rồi bỏ, trên dữ liệu đang có: không thấy dòng khác của file (hai dòng trùng SKU / mã vạch / tổ hợp tuỳ chọn chỉ
  lộ khi ghi thật). Sản phẩm mới: `name` ở dòng đầu, các dòng sau cùng `slug` và ngôn ngữ; dòng tạo một SKU bị lỗi thì các dòng sau
  của SKU đó không tạo gì (không sinh sản phẩm thiếu dữ liệu).
- **Xuất** (26/12/2026; phần chung ở mục "Sáu thứ phủ đủ"): exporter `catalog.products` (bộ lọc: đúng một đơn vị, trạng thái, thương hiệu, danh mục kèm danh mục con), `catalog.categories`, `catalog.brands` (đơn vị), cần `catalog.read`. Danh mục ra một
  lượt, cha trước con, vì file nhập ghi từng dòng theo thứ tự; quá 100.000 danh mục thì báo lỗi. Sản phẩm chưa có biến thể nào không vào file. Migration m0028 bỏ hai bảng `catalog_export…` của cách cũ và job còn chờ của nó: file cũ (giữ một ngày) mất
  khi nâng, người cần thì xuất lại.
- **File xuất nhập lại được không đổi gì.** Sang khách khác: xoá cột `org_id`; giá trị tuỳ chọn không biến thể nào dùng, ảnh, trạng thái bán, giá so sánh không sang.
- **Chặn công thức:** ô, và đoạn sau `;`, tab, xuống dòng trong ô, bắt đầu bằng `=`, `+`, `-`, `@` (cả dạng toàn chiều rộng) hay ô mở đầu bằng tab
  được thêm `'`; nhập thì gỡ đúng MỘT dấu đó: core gỡ dấu trước công thức theo luật của core, module gỡ phần luật của mình rộng hơn. Mã mà bảng tính đã đổi thành `4.00638E+12` bị từ chối.
- **Thuộc tính:** hai cột `attributes` (của sản phẩm) và `variant_attributes` (của biến thể), mỗi ô một đối tượng JSON `{mã: giá trị}` như REST (cột
  nhập của core khai cố định nên không có một cột mỗi thuộc tính). Mã không nêu thì giữ, `null` là bỏ. Thuộc tính, lựa chọn không có thì dòng lỗi,
  file không tự tạo và không mang định nghĩa: sang khách khác phải tạo định nghĩa cùng mã trước.
- **SEO:** bốn cột `meta_title`, `meta_description`, `canonical_url`, `noindex` theo ngôn ngữ, ở file sản phẩm và danh mục; canonical trỏ chính trang
  được lưu như REST (đi theo slug). Chữ mô tả ảnh, ảnh danh mục, logo thương hiệu không vào file.
- Giá nâng cao (K5: giá hẹn giờ, giá cửa hàng, bảng giá) chưa có trong file: việc sau.
- **Chưa làm, chờ sau:** importer chỉ cho giá (người có `catalog.prices.write` mà không có `catalog.write`); mở / ngừng bán qua file thì KHÔNG
  làm, việc đó ở màn quản trị.

### Nhãn AI và quyền `_own` (K10, do AI rà 23/12/2026)

Căn cứ và luật như mục nhãn AI của `content` (Luật 134/2025/QH15 Điều 11, NĐ 142/2026/NĐ-CP Điều 18). Bảng luật theo ngày chỉ có MỘT: `content::api::ai_notice_required`.

- **Nhãn theo từng ngôn ngữ** của sản phẩm và danh mục: `none`, `ai_assisted`, `ai_generated`. Bên gọi không phải người, hay lệnh qua tool MCP (dù khoá của người), ghi thứ người đọc thấy ở ngôn ngữ đó (tên,
  slug, mô tả, đơn vị, SEO, chữ mô tả ảnh, tên tuỳ chọn, thuộc tính kiểu chữ) thì nhãn thành `ai_generated`. Đổi mã thuế, giá, trạng thái, thứ tự không tính là viết; đảo hai chữ có sẵn cho nhau thì có. Dòng nhãn hàng mượn tiếng Việt, nên sửa chữ tiếng Việt thì trang thiếu tiếng đó cũng mang nhãn. Người sửa tiếp thì nhãn GIỮ, họ tự hạ nếu đúng.
  Trang thiếu tên tuỳ chọn / thuộc tính ở ngôn ngữ của nó thì mượn ngôn ngữ khác: chữ mượn cũng tính, và bản dịch thêm sau nhận nhãn cao nhất đang có nếu trang của nó hiện chữ có sẵn.
- **Hạ nhãn:** một NGƯỜI có `catalog.publish` ở nút đó (danh mục cũng vậy), không thì 403 `catalog.ai_label_locked`. Nâng thì ai sửa được cũng nâng được. Dữ liệu có trước m0023 nhãn `none`, người tạo để trống.
- **Mở bán** sản phẩm có chữ `ai_generated` phải do một người (409 `catalog.ai_review_required`), họ là người duyệt (`ai_reviewed`). Bên không phải người viết tiếp thì phải duyệt lại; khi sản phẩm ĐANG bán thì chữ
  hiện ngay kèm nhãn và `reviewed: false`, như chuyên mục của `content`: luật đòi thông báo, không đòi duyệt trước.
- **Trang công khai** trả `ai: {label, reviewed, notice_required}` ở sản phẩm (cả danh sách) và danh mục; website phải hiện thông báo khi `notice_required`. Thương hiệu chưa có chữ ngoài tên nên chưa có nhãn.
- **`catalog.write_own`:** tạo bản nháp, và sửa sản phẩm do CHÍNH bên gọi tạo (cùng tài khoản, cùng khoá API, cùng loại bên gọi) khi nó CHƯA TỪNG mở bán. **`catalog.delete_own`:** đưa nó vào thùng rác. Đặt giá vẫn cần
  `catalog.prices.write`, mở bán `catalog.publish`; khôi phục và xoá hẳn vẫn cần `catalog.delete`. Không có `publish_own`: agent không tự duyệt chữ của mình.
- **Chưa phủ:** người sửa được có thể bỏ một ngôn ngữ rồi thêm lại, nhãn của ngôn ngữ đó mất (như `content`; nhật ký event còn giữ); nhập CSV qua REST bằng khoá loại người do một agent cầm thì tính là người viết (qua MCP thì mang nhãn); tên thuộc tính, tên lựa chọn (K1) và tên thương hiệu không mang nhãn: là từ ngắn dùng chung, không gắn trang nào.

### Điều kiện bán theo luật (K2, do AI rà 23/12/2026)

- **Gói luật là dữ liệu đi kèm chương trình** (`rules/pack/vn-labels.json`: 69 nhóm nhãn chép nguyên văn; `vn.json`: nguồn, quy tắc, loại giấy tờ, lý do miễn nhãn), không nằm trong database: người vận hành và khách không
  có đường nào sửa hay nới, và sửa luật là một bản phát hành có xem lại. Mỗi quy tắc có mã, văn bản, điều, ngày bắt đầu, ngày hết. Khách chỉ làm hai việc: xếp danh mục vào nhóm của gói (`PUT /categories/{id}/rule-groups`),
  và thêm quy tắc riêng (`POST /rules`, có ngày hiệu lực, áp cho cả cửa hàng hay một danh mục).
- **Quy tắc chỉ cộng dồn:** của danh mục, danh mục cha, nút tổ chức và các nút trên đều áp. Tuổi lấy số lớn nhất, số lượng mua lấy số nhỏ nhất. Nên thêm nhóm hay thêm quy tắc không bao giờ nới. Rút danh mục khỏi nhóm thì bớt quy tắc:
  việc của một người có `catalog.manage`, ghi event. Lệnh trên danh mục không đi qua điều kiện bán của từng sản phẩm nên tự kiểm (`rules/leaving.rs`, 409 `catalog.category_on_sale`): không xoá được danh mục còn hàng đang bán theo quy tắc của danh mục trên nó; dời hay rút nhóm thì
  không được làm hàng đang bán mất nhóm nhãn cuối cùng, tính theo nút của từng sản phẩm. Chuyển sang nhóm nhãn KHÁC thì một người làm được (vd từ rượu sang hàng thường, giới hạn tuổi mất theo): đó là lời khai của họ, như khi đổi danh mục của chính sản phẩm.
- **Chưa xếp nhóm thì chưa bán được:** hàng `physical` phải có danh mục thuộc ít nhất một nhóm nhãn (`label_group`); không thuộc nhóm nào của Phụ lục I thì người xếp chọn `label-other`. Thuốc còn phải nói rõ loại
  (`subgroup`), vì chỉ thuốc không kê đơn bán lẻ trên mạng được. Máy không đoán nhóm: đoán sai là khẳng định sai trước pháp luật.
- **Một điều kiện:** `missing_for_sale` (giá, biến thể…) và `readiness::evaluate::problems` (luật) xét cùng chỗ, trong transaction đã khoá sản phẩm, cho mọi lệnh mở bán hay sửa hàng đang bán: REST, MCP, CSV, thùng rác. Combo kế
  thừa điều kiện của mọi thành phần. Thuộc tính chỉ tính giá trị đọc được (`known = true`), kiểu chữ phải có tiếng Việt.
- **Người, không phải agent:** xếp nhóm, thêm / xoá quy tắc, xác nhận / thôi dùng giấy tờ, sửa giấy đã xác nhận, miễn ghi nhãn (403 `catalog.person_required`). API key LOẠI NGƯỜI cũng bị từ chối ở các việc này (chặt hơn nhãn AI): đó là một
  chương trình chạy thay họ, còn đây là lời cam đoan. Người gọi qua MCP, kể cả tool nhập file `kernel.create_import` của core, bị coi như agent (`Principal::via_mcp`). Agent cũng không đưa được sản phẩm ra khỏi quy tắc bằng cách đổi danh mục
  hay loại, dời hay xoá danh mục (trừ bản nháp chưa từng bán do chính nó tạo). Agent được: nhập nháp giấy tờ, hỏi còn thiếu gì, tạo thuộc tính của gói.
- **Miễn ghi nhãn không miễn xếp nhóm:** chưa xếp thì không biết hàng có bị cấm bán hay giới hạn tuổi không (rượu cũ vẫn là rượu).
- **Miễn ghi nhãn** (`label_exemption`) là một lý do trong gói (hàng đã qua sử dụng, thực phẩm tươi không bao bì, vật liệu không bao bì: NĐ 37/2026 Điều 35 khoản 2), cần `catalog.publish`. Nó chỉ bỏ nghĩa vụ về nhãn, không bỏ cấm bán,
  tuổi hay giấy tờ.
- **Giấy tờ** (`catalog_document`): quyền riêng `catalog.documents.read` / `.write`. File (PDF, PNG, JPEG, WebP, tối đa 20 MiB) phải đang riêng tư; gắn xong là khoá như file bán (không ai công khai hay chia sẻ được nữa, đang có link chia sẻ thì đóng link và từ chối lần đầu), không ai xoá được khi giấy còn giữ nó (giấy đã xác nhận là chỗ dựa của hàng đã bán; gọi `erase-holder` trên giấy đã thôi dùng thì bản quét xoá được, kể cả khi giấy không ghi ai đứng tên, vì bản quét có thể mang tên người), chỉ tải qua endpoint kiểm quyền giấy tờ, trả về dạng tải xuống, không lưu cache. Chỉ tờ một người đã xác nhận mới
  tính; đã xác nhận thì không xoá, chỉ thôi dùng. Trang công khai chỉ có số, nơi cấp, người đứng tên, ngày, và chỉ của loại giấy mà LUẬT buộc công khai (thuốc: NĐ 163/2025 Điều 41); quy tắc của cửa hàng không công khai được giấy nào, vì người đặt quy tắc có khi không được xem giấy. Người chỉ có `catalog.read`
  biết được loại giấy nào còn thiếu, chờ xác nhận hay hết hạn ngày nào (để sửa hàng), không biết số, file, ghi chú. Giấy của cơ sở (đăng ký dược…) đặt `whole_unit`
  một lần cho cả nút và các nút dưới.
  File bị khoá trước khi dòng được ghi, nên mỗi lệnh khoá hay bỏ file xếp sẵn job `catalog.release_document_files` (chạy sau 1 giờ): máy chủ chết giữa chừng thì file vẫn trở lại với người tải lên.
- **Thuốc không kê đơn** (NĐ 163/2025 Điều 41 khoản 1): hai giấy của cơ sở phải có ngày cấp (`needs_issue_date`), và sản phẩm phải có ảnh (quy tắc `picture`; máy không biết ảnh có phải ảnh thật, có đang công khai không). Địa chỉ cơ sở ghi chung vào ô người đứng tên (`holder`), không có ô riêng.
- **Thuốc lá: chặn bán và trưng bày trên mạng từ 24/12/2026 (chủ dự án, 24/12/2026).** Đây là mức CHẶT HƠN luật do chủ dự án chọn: Luật 55/2026 (Điều 9 khoản 4 mới) cấm từ 01/7/2027, trừ trường hợp Chính phủ cho phép. Tên và điều khoản của quy tắc
  `tobacco-online` nói cả hai ngày, nên người bán không bị báo sai là luật đã có hiệu lực. Chọn ngày quyết định chứ không chọn ngày cũ hơn: `shown-at` của ngày trước 24/12/2026 không nói là bị ẩn, vì lúc đó trang vẫn mở. Máy chủ nào cài bản có quy tắc này muộn hơn ngày đó thì
  `shown-at` của mấy ngày ở giữa nói là bị ẩn dù trang còn mở (hệ thống không ghi ngày cài); `catalog` lên `main` đúng ngày 24/12/2026 nên khoảng này chỉ có ở máy chủ cài `catalog` giữa hai bản.
- **Thuốc lá điện tử, thuốc lá nung nóng: ẩn cả trang và ảnh từ 24/12/2026 (chủ dự án, 24/12/2026).** Bán thì đã bị cấm từ 01/3/2026 (Luật Đầu tư, quy tắc `banned-e-cigarettes-ban`, không đổi); quy tắc riêng `e-cigarettes-online` thêm phần trưng bày, để `shown-at` của ngày trước 24/12/2026
  không nói là bị ẩn. Căn cứ: Luật 55/2026 xếp hai loại này vào "thuốc lá" (Điều 2 khoản 1 điểm b), nên lệnh cấm trưng bày trên môi trường điện tử (Điều 9 khoản 4) áp cho chúng từ 01/7/2027. Trước ngày đó: Luật Quảng cáo 16/2012 Điều 7 khoản 1, 2 đã cấm QUẢNG CÁO chúng, nhưng không rõ một trang sản phẩm có
  phải là quảng cáo không, nên coi là chặt hơn luật do chủ dự án chọn. Hàng thuộc nhóm này có hai điều "không được bán" trong câu trả lời, vì là hai quy tắc.
- **Túi ngậm nicotine, shisha: chặn bán và trưng bày trên mạng từ 24/12/2026 (chủ dự án, 24/12/2026).** Cũng chặt hơn luật: Luật 55/2026 xếp chúng vào "thuốc lá" (Điều 2 khoản 1 điểm a), cấm kinh doanh và trưng bày từ 01/7/2027 (Điều 9 khoản 1, 4). Hai quy tắc nối nhau, không trùng ngày nào:
  `nicotine-pouch-shisha-online` tới hết 30/6/2027, rồi `nicotine-pouch-shisha-ban` là chính lệnh cấm của luật. Trong 30 ngày cuối trước 01/7/2027, "vì sao chưa bán được" báo trước cả quy tắc sau.
- **Ba nhóm khác mà Luật 55/2026 cấm KINH DOANH từ 01/7/2027 (chủ dự án, 24/12/2026):**
  - `e-cigarette-parts` (thiết bị, bộ phận rời của thuốc lá điện tử, nung nóng: Điều 9 khoản 1 điểm đ) và `tobacco-materials` (nguyên liệu thuốc lá cho điện tử, nung nóng, túi ngậm, shisha: điểm g): hệ thống chặn bán và ẩn trang từ 24/12/2026, sớm hơn luật. Điểm đ có ngoại lệ "trừ trường hợp được pháp luật cho phép":
    hệ thống không biết trường hợp nào, nên chặn hết.
  - `tobacco-imitations` (đồ mô phỏng bao thuốc, điếu thuốc; sản phẩm có cấu tạo, chức năng, được dùng như thuốc lá điện tử, nung nóng: điểm d): bán được tới hết 30/6/2027, ngừng đúng ngày luật.
  - **Trưng bày:** Điều 9 khoản 4 chỉ cấm trưng bày "thuốc lá" và bao bì, hình ảnh, nhãn của nó; ba nhóm này không nằm trong định nghĩa thuốc lá (Điều 2 khoản 1), nên luật KHÔNG nói riêng về việc trưng bày chúng. Hai nhóm đầu vẫn ẩn sau 01/7/2027, để trang đã đóng không tự mở lại đúng ngày lệnh cấm có hiệu lực (do AI chọn; tên quy tắc nói rõ).
    Nhóm mô phỏng thì chỉ cấm bán: trang của hàng từng bán còn mở như mọi hàng ngừng bán.
- **Chưa làm, chờ nghị định:** "sản phẩm thuốc lá khác" do Chính phủ quy định (Điều 2 khoản 1 điểm c, Điều 9 khoản 1 điểm e): chưa biết là gì nên chưa có nhóm.
- **Cách cấm trưng bày** (`no_display`, `rules/display.rs`): từ 0 giờ ngày của quy tắc, hàng của nhóm này, danh mục
  được xếp vào nhóm và combo có nó trả 451 ở trang, `resolve`, địa chỉ cũ, và vắng ở danh sách, tìm, bộ đếm, bộ sưu tập, gợi ý, menu, sitemap, dù hàng ngừng bán khác vẫn giữ trang. Tính lúc hỏi từ ngày trong gói luật (`from` của
  các quy tắc có `no_display` trong `rules/pack/vn.json`). Trước ngày đó không tốn câu truy vấn nào; sau đó cửa hàng không có nhóm này tốn một câu mỗi yêu cầu công khai, cửa hàng có nhóm này thêm vài câu theo số cấp danh mục, không theo số hàng (hàng bị cấm là một điều kiện của câu truy vấn, không nạp ID). Đo với 30.000 hàng bị cấm, đúng 0 giờ, job chưa chạy (ms, PostgreSQL / SQLite): danh sách 48 / 62, trang hàng bị cấm 25 / 23, bộ đếm 858 / 241 tới khi job ngừng bán xong.
  Ảnh đóng ở lượt kiểm đầu ngày, chỉ đụng hàng còn ảnh công khai, 200 hàng mỗi job (`catalog.settle_goods_files`); rút danh mục khỏi nhóm thì ảnh mở lại trong vài phút. Đổi danh mục của riêng một sản
  phẩm sau ngày cấm thì trang mở lại ngay nhưng ảnh phải đặt lại. Bản đã đăng còn trong quản trị. Trước 01/7/2027 phải xem nghị định hướng dẫn có cho phép trưng bày trường hợp nào không.
- **"Vì sao chưa bán được"** (`GET /products/{id}/sale-readiness`, tool `check_product_sale`): mọi thứ thiếu hôm nay, thứ sắp thiếu trong khoảng báo trước, căn cứ (văn bản, điều, link), cách sửa bằng tiếng Việt và tiếng Anh, việc nào cần
  người. Nội dung nhãn chỉ bắt buộc "khi có" (vd thành phần của hàng không có thành phần) là lời nhắc, không chặn: máy không biết hàng có hay không.
- **Kiểm đầu ngày:** core xếp cho mỗi khách một job đầu mỗi giờ (`Schedule::for_each_tenant`), job đó xếp lượt kiểm của hôm nay nếu chưa có, nên lượt chính là 0 giờ Việt Nam; máy chủ nghỉ qua nửa đêm, khách bị tạm khoá hay gói tạm không có `catalog` rồi mở lại thì được xét trong vòng một giờ. Tên lịch mang phiên bản của gói luật, nên cài gói mới giữa ngày thì xét lại ngay khi máy chủ khởi động. Khách vừa tách ra được xếp lượt đầu lúc nhận dữ liệu.
  Job xét 50 hàng một lô, tối đa 40 lô rồi xếp job nối tiếp; hàng nào lỗi thì bỏ qua, báo lỗi để chạy lại. Đổi quy tắc, nhóm, giấy tờ, dời hay xoá danh mục thì xét lại trong một, hai phút; dời một nút trong cây tổ chức thì chờ đầu ngày sau (nghe event của `organizations` là bắt mọi máy chủ phải cài module đó). Trang sản phẩm và `Catalog::sale_conditions` không chờ job mà tính lại lúc hỏi, nên hàng bị cấm từ
  0 giờ thì 0 giờ hai chỗ đó đã báo không bán; danh sách, tìm kiếm và `VariantInfo::sellable` chỉ xem trạng thái, còn hiện hàng đó tới khi job chạy xong (vài phút). `orders` phải hỏi `sale_conditions`.
- **Xử lý hàng đang bán khi gói luật bật (hay có quy tắc mới):** bị cấm bán, giấy hết hạn hay thôi dùng: ngừng đúng ngày. Thiếu thông tin chưa từng có: MẶC ĐỊNH ngừng ngay ở lượt kiểm thấy nó thiếu (chủ dự án, 24/12/2026: đúng chữ của luật). Loại thiếu ngừng ngay: nội dung nhãn, danh mục chưa xếp nhóm nhãn hay chưa nói rõ loại (thuốc), giấy tờ chưa có hay chưa ai xác nhận, ảnh bắt buộc của thuốc; theo gói luật
  hay theo quy tắc của cửa hàng. Thiếu giá, biến thể thì không: lượt kiểm chỉ xét quy tắc. Máy chủ đặt `APP_CATALOG_RULES_GRACE_DAYS` (0 tới 90) thì hàng được bán tiếp chừng ấy ngày tính từ hôm phát hiện, có cảnh báo, quá hạn thì ngừng; đó là lựa chọn của máy chủ, KHÔNG phải luật cho phép bán tiếp. Hạn chỉ cho một lần: quy tắc bị rút ra rồi đặt lại (đổi nhóm, đổi danh mục, ngừng bán rồi mở lại) thì hạn chạy tiếp phần còn lại (`entity::PAUSED`); được bổ sung trong lúc đang bị đòi thì mới tính lại từ đầu. Quy tắc vắng mặt quá 90 ngày thì quên, lần đòi sau báo trước và cho đủ hạn như mới (do AI chọn: nhớ mãi thì người làm đúng bị ngừng bán bất ngờ). Quy tắc có ngày bắt đầu ở phía trước, giấy sắp hết hạn: vẫn báo trước `APP_CATALOG_RULES_NOTICE_DAYS` ngày.
- **Báo cho người của cửa hàng** (chủ dự án duyệt 24/12/2026; `readiness/notice.rs`, m0026): hai loại thông báo, `catalog.products_stopped` (vừa bị hệ thống ngừng bán) và `catalog.products_at_risk` (sắp bị ngừng trong khoảng báo trước), vào hộp thư và email. Mỗi người tắt
  được từng loại, từng kênh ở tuỳ chọn thông báo của core. Ngôn ngữ theo tài khoản người nhận; chưa đặt thì tiếng Anh (luật của core).
  - **Gửi ai:** người giữ `catalog.publish` với tới đúng nút của hàng, kể cả có quyền từ nút trên: họ là người mở bán lại được. `notifications` tự tìm (`Recipient::HoldersAcross`); người của nhánh khác không nhận. Chỉ gửi cho MỘT quyền: gửi thêm cho `catalog.write` thì người giữ cả hai nhận hai lần.
  - **Câu báo không có tên hàng nào,** chỉ số lượng theo lý do chính, ngày ngừng sớm nhất và địa chỉ mở danh sách. Danh sách tự kiểm quyền lúc mở, nên người vừa mất quyền không đọc được gì từ thông báo cũ.
  - **Gộp theo người:** mỗi lượt kiểm một thông báo cho mỗi người, tính trên đúng những nút người đó với tới: người của một cửa hàng thấy số của cửa hàng mình, trụ sở thấy tổng. Hàng sắp ngừng thì mỗi ngày ngừng một thông báo, vì ngày của nút này không được nói cho người của nút khác.
    Cột `notice_id` của `catalog_sale_issue` mang dấu "chờ báo", ghi cùng transaction với việc ngừng bán; hết lượt, một câu `UPDATE` nhận mọi dòng đang chờ, một câu đếm theo nút, rồi xếp job `catalog.tell_shops` trong cùng transaction. Vì vậy hai máy
    cùng chạy hay job chạy lại không báo trùng, và số câu truy vấn không theo số hàng.
  - **Sắp ngừng:** mỗi ngày ngừng báo một lần; còn thiếu thứ khác mà ngày không đổi thì không báo lại.
  - Core bỏ thông báo thứ 21 trong một giờ của một người, nên hơn 10 thông báo trong một giờ, tính chung mọi lượt kiểm, thì phần sau gửi giờ kế. Nút đã bị xoá hay tách đi thì phần của nó bị bỏ. Tách khách giữa chừng: hàng còn dấu chờ thì khách mới tự báo; phần đã xếp mà còn hẹn giờ kế thì ở lại khách cũ và không gửi cho nút đã đi, danh sách vẫn đủ.
  - **Giới hạn đã biết:** core nhận tối đa 1.000 người mỗi lần gửi (`AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS`), tính chung mọi nút. Quá thì module chia đôi danh sách nút rồi gửi lại (`modules_common::parts`), nên ở chuỗi rất lớn người của trụ sở nhận vài tin; riêng một nút đã quá đông thì chỉ còn log lỗi. `content`, `engage`, `moderation` cũng vậy. Người bán ngừng bán rồi mở
    lại hàng đang được cảnh báo, hay quy tắc bị rút rồi đặt lại, thì được báo lại dù ngày ngừng như cũ: đó là lần mở bán mới, hay quy tắc mới.
  - **Lúc nâng cấp:** hàng đã ngừng từ trước không báo lại; hàng đang được cảnh báo thì báo một lần, và event `catalog.product_sale_at_risk` của nó ghi thêm một lần.
  - **Không có `notifications`** thì vẫn ngừng bán và đánh dấu, chỉ không gửi; cài sau thì không bật ra chuyện cũ.
  - **Trang quản trị phải có** `/catalog/sale-issues?state=stopped|warned&org_id=<nút>`: link trong thông báo mở trang đó; trang gọi `GET /catalog/sale-issues` với cùng tham số (`org_id` mới thêm, cả ở tool `list_sale_issues`).
- **`APP_CATALOG_LAW_PACK`** (`vn` mặc định, `none`) là cài đặt của máy chủ, không phải của khách: khách không tự tắt được luật. `none` chỉ cho máy chủ không bán gì ở Việt Nam. Test không thử luật thì đặt `none`.
- **Cho `orders`:** `Catalog::sale_conditions(ids, …)`, tối đa 500 ID biến thể: `allowed`, tuổi tối thiểu, số lượng tối đa mỗi đơn, câu cảnh báo, xuất xứ, bên chịu trách nhiệm. Combo mang tuổi, số lượng, câu cảnh báo, lệnh cấm chặt nhất của các món; xuất xứ và bên chịu trách nhiệm thì hỏi từng món. `orders` phải tự kiểm tuổi, số lượng và từ chối khi `allowed = false`; đơn đặt trên mạng thì
  không nhận tiền mặt khi `no_cash`. `age_declaration`: website hỏi tên, tuổi trước khi cho xem hàng.
- **Rượu, bia bán trên mạng (gói luật 2026-12-26.1, do AI rà 26/12/2026):** ngoài tuổi 18 có hai quy tắc. `age_declaration` (NĐ 24/2020 Điều 6 khoản 1): người xem khai TÊN và TUỔI trước khi thấy, tìm thấy hàng. `no_cash` (Luật 44/2019 Điều 16 khoản 4): không nhận tiền mặt, kể cả lúc giao.
  Cả hai có trong điều kiện bán (`api`, trang sản phẩm; danh sách công khai có `min_age`, `age_declaration`), không chặn việc mở bán, combo có món như vậy thì cũng vậy. Cửa hàng tự đặt được hai loại quy tắc này cho hàng khác.
  Máy chủ không biết ai đang xem trang công khai nên **website phải hỏi**: xem "Việc của giao diện" ngay dưới.
- **Vận hành: cửa hàng tự đặt quy tắc tuổi cho rượu, bia.** Từ bản 26/12/2026 chỉ hàng mang `no_cash` mới không nhận tiền mặt; tuổi 18 không còn kéo theo việc đó. Danh mục nằm trong nhóm rượu, bia của gói luật thì tự có; cửa hàng chỉ tự đặt `min_age` thì KHÔNG. Chương trình nêu ra chứ không tự sửa, vì không đoán được hàng 18+ có phải rượu, bia không:
  số liệu tổng quan `catalog.rules_to_review` và danh sách `GET /catalog/rules?review=true` (tool `catalog.list_rules`) là các quy tắc tuổi từ 18 đang áp dụng mà không có `no_cash` phủ hết hàng của nó, và danh mục không ở trong nhóm luật nào tự đòi tuổi (`rules/review.rs`). Là rượu, bia thì xếp danh mục vào nhóm của gói luật (nên làm), hay thêm quy tắc `no_cash` cho cùng danh mục, cùng nút. Hàng 18+ khác thì bỏ qua được.
  Gói luật tắt (`APP_CATALOG_LAW_PACK=none`, máy chủ không bán gì ở Việt Nam) thì không nêu gì.

**Việc của giao diện (website, app): hàng phải khai tuổi, và lọc hàng còn**

1. `age_declaration = true` (danh sách công khai và trang sản phẩm, trong điều kiện bán): hỏi TÊN và TUỔI trước khi cho xem, tìm thấy hàng. Chưa khai đủ, hay chưa đủ `min_age`, thì che tên, ảnh, giá ở mọi chỗ: danh sách, ô tìm, gợi ý, giỏ. Máy chủ không tự che vì không biết ai đang xem.
2. Không đưa hàng này vào trang, khu vực, quảng cáo dành cho người dưới 18 tuổi (NĐ 24/2020/NĐ-CP Điều 6 khoản 2).
3. Lúc đặt: `POST /orders/checkout/quote` trả `address_required = true` thì hỏi địa chỉ cư trú của người mua kể cả khi họ chọn tự đến nhận; ghi rõ là nơi ở, không phải nơi giao. `min_age` khác `null` thì hỏi lại và gửi `confirm_age`.
4. Chỉ hiện cách trả tiền có trong `payment_methods` của quote; đừng tự thêm tiền mặt. Trang nhân viên: đơn có `no_cash = true` thì ẩn "tiền mặt" ở chỗ ghi tiền; máy chủ cũng từ chối (`orders.cash_not_allowed`).
5. Trang giao hàng nhắc kiểm tuổi người nhận khi nghi ngờ (khoản 3).
6. `in_stock=true` chỉ để lọc, chậm hơn kho một nhịp: trang sản phẩm vẫn hỏi `GET /inventory/public/availability`. Không gửi cùng `count=true`.
7. Trang quản trị nên hiện `catalog.rules_to_review` cạnh `catalog.sale_at_risk`, bấm vào mở danh sách `review=true`.
- **Cấm bán trên mạng** hiện chặn cả việc mở bán trong `catalog`, vì mọi hàng đang bán đều lên website. Khi có `pos` thì xét tách "bán tại quầy".
- **Kích cỡ lô khi test:** `readiness/job.rs` dùng lô 2, 2 lượt khi `cfg!(test)`, để phần job nối tiếp chạy thật mà không phải tạo hàng nghìn sản phẩm.
- **Ngày của quy tắc và giấy tờ** nhận từ năm 1900 (`check_day`): trước đó gần như chắc là gõ nhầm. Không có hạn thì bỏ trống; 31/12/9999 cũng nhận.
- **Một hàng có dữ liệu hỏng** không giữ các hàng khác lại: lượt kiểm đầu ngày và lượt giữ bản đã đăng xét lại từng hàng một, báo lỗi cho hàng đó.
- **Tách / gộp khách:** nhóm và quy tắc ở nút trên chép sang khách mới, để việc tách không nới điều kiện nào. Giấy tờ đi theo nút đã đặt chúng, kèm file; giấy ở nút trên thì ở lại vì nó đứng tên cơ sở cũ: khách mới nộp giấy của mình (trong
  lúc đó hàng đang bán mà thiếu giấy thì ngừng bán như trên). Cảnh báo đi theo sản phẩm.
- **Chưa làm:** điều kiện riêng cho thiết bị y tế loại B, C, D; giấy chứng nhận hợp quy của đồ chơi; truy xuất nguồn gốc (TT 31/2026/TT-BCT); nguyên liệu làm thuốc (chưa có loại phù hợp nên không mở bán được); xác minh tuổi thật của người mua (việc của website và `orders`).

**Hướng dẫn vận hành: bật gói luật trên cửa hàng đang bán**

1. Trước khi nâng cấp: mặc định hàng đang bán mà thiếu thông tin bắt buộc bị ngừng ngay ở lượt kiểm đầu tiên, trong vòng một giờ sau khi khởi động; danh mục chưa xếp nhóm thì mọi hàng hữu hình trong đó ngừng. Cần thời gian làm bước 2 tới 4 thì đặt
   `APP_CATALOG_RULES_GRACE_DAYS` (1 tới 90) TRƯỚC khi bật, xong việc thì bỏ. Không đặt `APP_CATALOG_LAW_PACK=none` để tránh việc này. Thuốc lá, hàng cấm, giấy hết hạn không bao giờ có thời gian chờ.
2. Ngay sau khi nâng cấp: `POST /catalog/rules/attributes` tạo sẵn các thuộc tính của nhãn (xuất xứ, bên chịu trách nhiệm…); xem gói ở `GET /catalog/rules/law`.
3. Xếp từng danh mục cấp cao nhất vào nhóm (`PUT /catalog/categories/{id}/rule-groups`); danh mục con hưởng theo. Hàng bán lẻ thường thuộc một nhóm nhãn; thuốc, mỹ phẩm, thực phẩm chức năng, sữa trẻ em, rượu bia, thuốc lá thì xếp thêm nhóm riêng.
4. Nhập giấy tờ, một người đối chiếu bản gốc rồi bấm xác nhận.
5. Theo dõi `GET /catalog/sale-issues` (hàng nào, thiếu gì, ngày nào bị ngừng) và event `catalog.product_sale_at_risk`, `catalog.product_stopped_by_rules`. Điền thuộc tính hàng loạt bằng file CSV.
6. Hàng đã bị ngừng: bổ sung rồi mở bán lại; hệ thống không tự mở lại.
7. Trước khi tách một nhánh thành khách riêng: đặt giấy tờ ở chính nhánh đó; để sau khi tách mới nộp thì hàng dựa vào giấy của nút trên đã bị ngừng bán, phải mở lại. Nhóm, quy tắc tự sang.

### Ẩn vì lý do pháp lý (K11, do AI rà 23/12/2026)

Căn cứ, nguồn, thời hạn 6 / 24 / 48 giờ, luật nhập liệu và hạn giữ sổ 24 tháng: như mục "Ẩn vì lý do pháp lý — 451" của `content`. Luật chỉ có MỘT chỗ, `content::api::TakedownRequest` (kèm `check_lift`,
`ensure_lift_basis`, `check_erase_reason`, `restrictions_kept_since`); `catalog` chỉ giữ sổ của nó (`catalog_restriction`, m0024) và biết thứ gì bị ẩn. Khác `content` ở các điểm sau.

- **Lớp phủ theo sản phẩm hay danh mục, theo nơi.** Trạng thái bán và cờ hiện không đổi; gỡ ẩn là hiện lại như cũ (hàng đang ngừng bán thì vẫn ngừng). Một thứ mang được nhiều lệnh, gỡ hết mới hiện.
  `org_id` là nút của chính nó thì ẩn ở mọi website (`everywhere`); là một nút bên dưới thì chỉ ẩn ở website, giá của nút đó và các nút dưới nó. Người chỉ có quyền ở một chi nhánh ẩn được hàng chung khỏi website
  của mình, nhưng chỉ với hàng người mua đã từng thấy: không dò được hàng nháp của nút trên. Website không gắn nút (cả khách) chỉ theo lệnh "mọi website".
- **Người mua:** 451 `catalog.public_restricted` ở trang, địa chỉ cũ, `resolve`, gợi ý mua kèm, danh sách lọc theo danh mục bị ẩn; không nói vì sao, không nói tên. Vắng ở danh sách, bộ lọc và số đếm, tìm, gợi ý,
  bộ sưu tập, hàng tương tự, sitemap. Danh mục của nhánh khác, hay chưa cho hiện, thì vẫn 404. Combo có món bị ẩn còn trang nhưng không mua được và không nêu món đó. Mọi đường công khai hỏi cùng một chỗ, `restrictions::Hidden`, đọc một lần mỗi yêu cầu.
- **Danh mục bị ẩn:** trang của nó 451, danh mục bên dưới 404, hàng bên trong VẪN bán: hàng nào vi phạm thì ẩn từng hàng.
- **Module khác:** `catalog::api` trả `sellable: false`, `restricted: true`, không trả giá, `sale_conditions` trả `allowed: false`. `orders` phải hỏi lại lúc đặt hàng.
  Lệnh ở một chi nhánh chỉ thấy được qua giá: `list_prices` ở nút đó không trả giá, kể cả của combo có món bị ẩn ở đó. Không có giá thì không bán.
- **Hàng số đã bán:** người ĐÃ MUA cũng không tải được trong lúc ẩn (`digital_downloads` bỏ file đó, `open_digital_file` trả 451, đừng trừ lượt), vì phát tiếp thứ bị yêu cầu gỡ vẫn là vi phạm; quyền tải còn nguyên, gỡ ẩn là tải tiếp. Chọn cách an toàn cho mọi
  căn cứ, không tách theo lý do. Lệnh ở một chi nhánh chỉ chặn người mua ở đó khi `orders` nói nơi bán (`DigitalPurchase::sold_at`); không nói thì lệnh ở đâu cũng chặn. Hạn tải tính theo ngày vẫn chạy trong lúc ẩn: `orders` quyết gia hạn hay hoàn tiền. `digital_goods` không đổi, để đơn đã trả tiền vẫn chép được.
- **Đang ẩn thì không** mở bán (lệnh "mọi website"; hàng nháp cũng ẩn được để chặn trước), không xoá (lệnh nào cũng vậy). Sửa được. Địa chỉ cũ của nó được giữ: hàng khác không mở bán hay hiện ở địa chỉ đó
  (409 `catalog.address_reserved`), không thì địa chỉ vi phạm trở lại với nội dung khác. Khe hẹp còn lại: danh mục
  nằm dưới cha chưa hiện đã nhận slug đó từ TRƯỚC lệnh ẩn thì vẫn hiện ở đó khi cha được cho hiện (nội dung là của nó, không phải của thứ bị ẩn).
- **Quyền:** `catalog.restrictions.manage` (ẩn), `catalog.restrictions.lift` (gỡ, xoá chứng cứ), luôn kèm `catalog.read`; agent gỡ hay xoá chứng cứ phải có người duyệt. Ẩn, gỡ chạy cả khi khách chỉ đọc hay nút bị khoá.
- **Sổ** giữ nguyên văn thứ người mua đang thấy lúc ẩn (cùng dạng với bản đã đăng, không giá), còn cả khi danh mục đã bị xoá. Event `catalog.product_restricted`, `catalog.category_restricted` mang địa chỉ để xoá cache,
  không mang căn cứ, cơ quan, ghi chú. Không tự gỡ khi hết hạn nào: `due_at` là hạn phải ẩn xong.
- **Ảnh** đóng như khi vào thùng rác (`closing.rs`), danh mục thì cả ảnh của nhánh dưới; ẩn ở một chi nhánh thì ảnh còn mở vì website khác còn hiện. `visible_images` nêu ảnh còn mở được.
- **Tách / gộp khách:** lệnh đi theo thứ bị ẩn, danh mục chép sang thì lệnh chép theo; khách mới tự gỡ được bản của mình. Lệnh đặt ở một nút GIỮA danh mục và nhánh tách đi đang ẩn danh mục ở website của nhánh, nên theo sang và thành lệnh cho mọi website của khách mới: đổi nơi áp dụng ngay trong lượt chép (`relocation/splitting.rs`), vì sau đó khách mới không còn biết nút giữa từng nằm trên mình. Lệnh chỉ dành cho nhánh khác thì không theo sang. Bản chép
  nhận ID mới, nên khi gộp về, lệnh mà bên này chưa gỡ còn hiệu lực ở nhánh đó dù bên kia đã gỡ. Nhánh đã tách đi thì lệnh của nó trên thứ ở lại nằm yên trong sổ, mang một nút không
  còn trong cây: KHÔNG gắn chúng vào nút khác khi dọn nút lạc (`autoxide tenant stray-units`), không thì thứ đó bị ẩn ở nơi không ai ra lệnh. Lượt tách phải xử lý xong event
  trước khi gộp lại (core đợi; event hỏng hẳn thì sửa trước). `origin_id` nối các bản của một lệnh nên tách rồi gộp nhiều lần không nhân đôi sổ.
  Việc xoá sớm nguyên văn (`erase`) làm trên TỪNG lệnh, của từng khách: bản chép ở khách kia là sổ của khách đó, có khi còn phải giữ làm chứng cứ, nên không tự xoá theo. Trước khi gộp thì xoá ở cả hai bên; quên thì nguyên văn theo bản của nhánh về lại sổ, xoá lần nữa ở đó.
- **Dữ liệu cá nhân trong sổ:** căn cứ, số văn bản, ghi chú không xoá sớm được, nên không ghi thông tin của người khiếu nại vào đó (mô tả trường trong API nói rõ).
- **Lùi m0024** (mất sổ): sản phẩm đang bị ẩn về lại bản nháp, danh mục đang bị ẩn thành không hiện, để bản cũ không cho chúng hiện lại; xuất sổ ra trước.

### Bản đã đăng (K11, do AI rà 23/12/2026)

- **Ghi gì:** mỗi lần thứ người mua thấy đổi, bản cũ ở lại (`catalog_version`, `versions.rs`): dữ liệu nhãn (tên, dòng nhãn, câu cảnh báo, tuổi, giới hạn mua, giấy tờ phải công khai) và phần còn lại (chữ, SEO, nhãn AI, ảnh,
  tuỳ chọn, thuộc tính, biến thể kèm lượng tịnh và hạn dùng, bảo hành, trạng thái bán). Hàng số chỉ chép số file, dung lượng, điều kiện tải như trang công khai, không bao giờ tên hay ID file bán. Chữ chép nguyên văn vì thương hiệu, thuộc tính, quy tắc nằm ở bảng khác. Hàng chưa từng mở bán, danh mục chưa từng hiện thì không ghi. Thêm trường nào vào trang công khai thì
  thêm vào `versions/snapshot.rs` kèm `#[serde(default)]`.
- **Giá không chép:** `GET /products/{id}/shown-at?at=…&org_id=…` ghép bản lúc đó với giá dựng lại từ sổ lịch sử giá (K5) tại nút đó. `restricted`: lúc đó đang có lệnh ẩn, hay gói luật không cho trưng bày ngày đó (theo nhóm mà danh mục đang mang hôm nay, sổ không giữ nhóm của ngày cũ).
- **Hai cờ thêm sau (`age_declaration`, `no_cash`)** chỉ ghi khi `true`: bản của hàng khác giữ nguyên từng chữ, nên nâng cấp không đẻ ra bản mới cho mọi hàng. Hàng có cờ thì được ghi thêm đúng một bản sau khi nâng.
- **Lúc ghi:** cùng transaction với lệnh sửa sản phẩm, danh mục. Thứ nằm ngoài sản phẩm đổi (thương hiệu, định nghĩa thuộc tính, quy tắc, giấy tờ, gói luật và ngày hiệu lực của nó, nút dời chỗ, tách / gộp; món trong một combo) thì job
  `catalog.keep_versions` ghi trong một, hai phút, lấy đúng giờ đổi. Đổi hai lần trước khi job kịp chạy thì chỉ bản sau được ghi. Một dòng CSV sửa nhiều phần thì
  để lại vài bản cách nhau dưới một giây; chỉ bản cuối từng công khai.
- **Giữ bao lâu** (`versions/law.rs`, có ngày hiệu lực): tính từ lúc bản đó THÔI công khai, phần nội dung 12 tháng (Luật TMĐT 122/2025/QH15 Điều 16 khoản 1 điểm d), dữ liệu nhãn 60 tháng (NĐ 37/2026/NĐ-CP Điều 41 khoản 6
  điểm c, luật viết cho chủ nền tảng, ta áp cho mọi cửa hàng). Luật tính từ lúc đăng; ta tính từ lúc thay, nên không ngắn hơn. Job `catalog.clean_versions` dọn mỗi ngày; bản đang công khai không bao giờ bị dọn.
- **Ai xem:** người có `catalog.read` ở nút của sản phẩm; số giấy, nơi cấp, người đứng tên cần thêm `catalog.documents.read`. Không endpoint công khai. Không endpoint, tool nào sửa hay xoá một bản.
- **Dữ liệu cá nhân:** bản không ghi ai sửa. Tên người đứng tên giấy tờ để ở bảng riêng (`catalog_document_holder`), bản chỉ trỏ tới, nên `POST /documents/{id}/erase-holder` xoá khỏi mọi bản cũ và chứng cứ mà không sửa
  bản nào; tên cũ hơn hạn giữ (60 tháng) mà không còn bản hay chứng cứ nào trỏ tới thì job dọn xoá, xoá một bản hay chứng cứ không kéo tên mất theo (hàng của một nhánh đã tách có thể còn trỏ tới nó); tên giấy đang phải hiện thì phải thôi dùng giấy hay đổi tên trước. Tên người gõ thẳng vào mô tả, dòng nhãn thì không tách ra được: mất khi hết hạn giữ (suy luận: luật buộc lưu là căn cứ giữ lại dù có yêu cầu xoá).
- **Giới hạn:** ảnh chỉ giữ ID file, file bị xoá thì bản cũ không còn hình (cách giữ file làm chứng cứ của core chưa dùng, lý do ở `CORE-REQUESTS.md`). Hàng đã mở bán từ trước m0024: bản đầu được ghi ở lần sửa đầu tiên, giờ bắt đầu
  là lần sửa trước đó, dòng nhãn là dòng lúc ghi. Tách khách: tên trên giấy tờ của nút trên ở lại khách cũ, bản cũ bên khách mới chỉ còn số giấy, và ở khác database thì
  tên đó chỉ mất khi có yêu cầu xoá hay quá 60 tháng (job dọn quét cả tên không còn bản nào nhắc). Bản danh mục ghi cờ hiện của chính nó, không ghi cha nó có ẩn không. Danh mục được chép khi tách thì bản cũ của nó ở lại khách cũ, khách mới có bản đầu, giờ bắt đầu là lần sửa cuối trước khi tách;
  gộp về thì bản đang công khai của bên vừa gộp được đóng lại, chỉ bản của khách nhận còn công khai.

### Số đo, hạn dùng, bảo hành, cách kho theo dõi (K12, m0025, do AI rà 23/12/2026)

- **Lượng tịnh ở biến thể:** `count` gói × `value` đơn vị (`6 × 330 ml`), số nguyên, không số lẻ (1,5 lít là 1500 ml). Mười hai đơn vị trong code (`variants_facts::UNITS`: mg, g, kg, ml, l, m3, mm, cm, m, cm2, m2, piece);
  mỗi đơn vị quy về đơn vị gốc bằng một phép nhân nguyên, trả kèm `base_total` / `base_unit` để so hai cỡ. Trần 1.000.000 × 1.000 gói, nên tổng luôn dưới 2^53.
  **Giá theo đơn vị** (`measure_price`: đồng/kg, đồng/l, đồng/m³, đồng/m, đồng/m², đồng/cái) tính từ giá đang trả và `base_total`, làm tròn nửa lên tới 1 đồng, trả cạnh mọi giá của biến thể có lượng tịnh (website, danh sách, quản trị, `GET /unit-prices`). Mỗi loại đo chỉ một đơn vị lớn để hai cỡ so được với nhau
  (riêng hàng ghi bằng m³ thì đồng/m³). Chỉ để hiện, không nhân ngược ra giá. Không tìm thấy điều luật nào buộc hiện giá theo đơn vị (Luật Giá Điều 29 chỉ đòi giá gắn với số lượng hoặc khối lượng phù hợp). Trang "người mua đã thấy gì lúc đó" (`shown-at`) không có số này, vì lượng tịnh lúc đó có thể khác.
- **Khối lượng và kích thước giao hàng** là bốn cột có từ K0 (`weight_grams`, `length_mm`…): cỡ gói hàng, cho `shipping`, không phải lượng tịnh.
- **Hạn dùng ở biến thể** là khoảng thời gian kể từ ngày sản xuất (12 tháng). Ngày hết hạn của từng lô là việc của `inventory`.
- **Kho theo dõi gì** (`track_lots`, `track_serials`, `track_expiry`): chỉ là cờ, trả theo lô ID ở `catalog::api::VariantInfo` và trong event của biến thể. Theo hạn thì phải theo lô hay serial (ngày hết hạn là của một lô hay một chiếc).
  Đổi được cả khi đang bán: `catalog` không biết còn tồn hay không, kho giữ thứ nó đã ghi. Trang công khai không trả cờ này.
- **Chỉ hàng `physical`** có lượng tịnh, hạn dùng, cờ kho (409 `catalog.physical_only`, cả khi đổi loại); combo thì hỏi từng món.
- **Bảo hành ở SẢN PHẨM**, không theo biến thể: thời hạn, tính từ lúc nào (mua, giao, kích hoạt), và theo ngôn ngữ: nơi bảo hành, nội dung và cách làm, trường hợp loại trừ. Đủ các mục mà Luật 19/2023/QH15 Điều 30 khoản 2 điểm a buộc công bố;
  hiện trên trang sản phẩm vì Điều 37 khoản 1 điểm h đòi cho biết bảo hành trước giao dịch từ xa [G, văn bản hợp nhất 180/VBHN-VPQH trên datafiles.chinhphu.vn]. Khai rõ "không bảo hành" (`covered: false`) khác với chưa khai (`null`). Không chặn mở bán khi chưa khai:
  Điều 30 khoản 1 để bảo hành theo thoả thuận hoặc theo luật riêng của từng mặt hàng. Chữ bảo hành tính vào nhãn AI của ngôn ngữ đó.
- **Một nguồn với nhãn (K2):** năm nội dung nhãn đọc từ cột khi cột có giá trị (`variants_label.rs`): `dinh-luong` (lượng tịnh), `khoi-luong` (lượng tịnh, khi đo bằng khối lượng), `han-dung` (hạn dùng), `co-so-bao-hanh` (nơi bảo hành bằng tiếng Việt), `ma-so-ma-vach`
  (mã vạch, khi là GTIN). Khai cột là đủ điều kiện bán, không phải điền thuộc tính. Đã điền cả hai thì **cột thắng ở mọi chỗ người mua thấy**, thuộc tính cùng mã không hiện nữa, cũng không vào bộ lọc hay điều kiện của bộ sưu tập (không xoá: bỏ cột thì nó hiện lại). Chưa có cột thì thuộc tính vẫn tính, cho thứ không viết được bằng số ("1 máy, 1 bộ sạc").
- **File CSV:** bảy cột `net_content` (`6x330 ml`), `shelf_life` (`12 month`), `tracking` (`lots|expiry`, `none`), `warranty` (`24 month|purchase`, `none`), `warranty_place`, `warranty_conditions`, `warranty_exclusions` (theo ngôn ngữ của dòng). Chữ bảo hành ở ngôn ngữ mà sản phẩm
  không có bản dịch thì không vào file. Tool MCP `set_variant_measures`, `set_warranty`.
- **Chưa đối chiếu:** cách ghi đơn vị trên nhãn theo Phụ lục II NĐ 37/2026/NĐ-CP (khi nào phải dùng kg thay g…): module hiện đúng đơn vị người bán chọn.

### Địa chỉ và ảnh

- Sản phẩm `/san-pham/<slug>`, danh mục `/danh-muc/<slug>`, thương hiệu `/thuong-hieu/<slug>`, bộ sưu tập `/bo-suu-tap/<slug>`; ngôn ngữ mặc định của website không có tiền tố. Dựng ở một chỗ (`addresses.rs`), cùng quy ước và cùng cách báo
  chỗ sai với `content`.
- **Ba tầng tiền tố:** website (`catalog.sites`, theo khoá của `content.sites`) → khách (`catalog.product_prefix`, `.category_prefix`, `.brand_prefix`, `.collection_prefix`) → chương trình (`APP_CATALOG_PRODUCT_PREFIX`…). Bắt buộc
  có tiền tố. Trùng nhau, trùng mã ngôn ngữ, hay đụng `content` trên cùng website (tiền tố trùng, trên hay dưới tiền tố của nó; một trang đang đăng ở đúng đó) thì bỏ cả tầng đó. Cài đặt riêng thay vì thêm trường vào `content.sites`: `content` không phải biết khái niệm của module khác.
  Website chỉ nhận diện theo tên miền, không khai trong `content.sites`, thì không có khoá nên theo tiền tố của khách.
- **Không đụng trang của `content` (K13).** Tiền tố là cài đặt do core lưu; module kiểm được lúc lưu nhưng không khoá chung được với lệnh đăng trang của `content`. Nên có hai lớp:
  1. Chặn trước khi ghi, ở cả hai phía: `POST /catalog/addresses/check` (409 `catalog.prefix_is_page`, tính cả trang nháp mà người gọi đọc được; trang nháp khác thì không nói ra, và nó không đăng vào đó được nữa; 422 `catalog.prefix_in_content`), và phía `content` như trên. Lưu cài đặt cũng qua đúng luật đó (`seo/setting_guard.rs`), trừ trang nháp: nó không đăng vào đó được nữa.
  2. Tính lại lúc đọc (`Layers::settle`): bộ tiền tố đang hiệu lực là hàm thuần của cài đặt và các trang ĐANG ĐĂNG, `content` luôn thắng. Hai lệnh cùng lúc theo thứ tự nào, hay cấu hình của chương trình đổi, cũng không bao giờ có hai
     thứ cùng hiện ở một địa chỉ: tiền tố đụng thì dùng của tầng trên, tầng của chương trình cũng đụng thì thêm `-2` tới `-5`, hết nữa thì `/_product`… (`content` không nhận `_` nên không bao giờ đụng). `GET /catalog/addresses` nói rõ chỗ đụng. Trang đi khỏi đó thì tiền tố tự có hiệu lực, địa chỉ tạm chuyển hướng.
  Giá phải trả: thêm một câu truy vấn theo index cho mỗi request công khai của `catalog`. Đã cân nhắc bảng "giữ chỗ" trong `content`: phải chờ event mới giữ được, và cài đặt lưu rồi vẫn phải xét "giữ được chưa" ở mỗi lần đọc.
  Chỉ xét trang mà website đó thấy; request cho cả khách (không `site`, tên miền không gắn nút) thấy trang của mọi chi nhánh nên xét hết. Vì vậy khách nhận gộp phải khai `content.sites` TRƯỚC (mục "GỘP: trước"): không thì
  trang `/san-pham` của khách vừa gộp dời địa chỉ hàng của cả cửa hàng. Đoạn đầu của tiền tố cũng không được là ngôn ngữ của `content`, và trang không được ở mã ngôn ngữ của `catalog`; bật thêm ngôn ngữ sau thì trang có sẵn không kiểm lại. Khách có sẵn trang `/san-pham` trước khi dùng `catalog`: hàng ở `/san-pham-2` cho tới
  khi đổi slug trang hay đặt tiền tố khác.
- **Đổi slug, địa chỉ cũ chuyển hướng 301** (`seo/former.rs`): luật như chuyên mục của `content`, khác cách ghi. Dòng trỏ tới ID chứ không tới một địa chỉ, nên luôn một bước, không vòng, không phải viết lại chuỗi. Khoá của
  dòng có nút tổ chức: website này dùng lại một slug không phá địa chỉ cũ của website khác, nên không cần các lỗi 409 `…path_reserved` của `content`. Đích không hiện trên website đang hỏi thì 404, không nói tên nó.
  Bỏ ngôn ngữ, xoá danh mục / thương hiệu lúc đang hiện: 410. Sản phẩm chưa từng mở bán không để lại gì. Slug TỰ SINH tránh địa chỉ cũ của sản phẩm khác; slug tự đặt thì dùng lại được, và địa chỉ thuộc hàng mới khi nó mở bán.
  Không phát event riêng cho chuyển hướng: `catalog.product_updated`, `category_updated`, `brand_updated` đã có slug trước / sau. Chưa có chuyển hướng đặt tay trong `catalog` (đặt ở `content`).
- **Đổi tiền tố:** sổ `catalog_prefix`, như `content_prefix`. Ghi khi một trang mới hiện ra hay một cài đặt đổi, qua event (chậm vài giây): đổi tiền tố hai lần liền trong vài giây thì tiền tố ở giữa có thể không được nhớ.
- **`resolve` riêng của module** (`GET /catalog/public/resolve`): website hỏi `catalog` TRƯỚC, `content` khi 404. Không đảo lại: trang viết tay từng ở
  `/san-pham/ao` để lại chuyển hướng hay 410 trong `content`, và sẽ che sản phẩm nay ở đó. Chiều kia thì an toàn: tiền tố CŨ của `catalog` nhường mọi trang và tiền tố đang dùng của `content`. `content` không gọi ngược `catalog`.
- **Hàng ngừng bán** (chờ chủ dự án, đang làm theo khuyến nghị): giữ trang, `sale_status: discontinued`, bỏ khỏi danh sách, tìm kiếm, sitemap. Vì: thông tin hàng đã đăng phải truy cập được ít nhất 1 năm (bảng dưới), và link từ nơi khác
  không hỏng. Trang còn trả giá lần cuối. Sửa hàng đã ngừng bán thì trang hiện ngay, kể cả giá mới chưa mở bán. Đổi ý: hằng `KEEP_STOPPED_PAGES` trong `seo.rs`, một chỗ. Muốn gỡ hẳn trang vì lý do pháp lý thì dùng lệnh ẩn (mục "Ẩn vì lý do pháp lý"), không dùng "ngừng bán".
- **SEO** nằm trên dòng chữ của từng ngôn ngữ (sản phẩm, danh mục), theo phiên bản của bản ghi; sản phẩm đang bán thì hiện ngay. Không có ảnh chia sẻ riêng: dùng ảnh đầu của sản phẩm, ảnh danh mục. Thương hiệu chưa có SEO riêng.
  Canonical trỏ chính trang được lưu với chỗ trống cho slug nên tự theo khi đổi slug; đổi tiền tố thì không theo (như `content`). Chỉ nhận ASCII nhìn thấy được, chặt hơn `content` (nó tự mã hoá chữ có dấu).
- **Sitemap riêng** (`GET /catalog/public/sitemap.xml`), website đặt ở `/catalog-sitemap.xml` và nêu trong `robots.txt` cạnh `/sitemap.xml` của `content`. Có sản phẩm đang bán, danh mục đang hiện, thương hiệu; 2000 mục mỗi tệp; cả tệp phải xong trong 8 giây, quá thì 503.
- **Dữ liệu có cấu trúc `Product`** do website dựng từ trang sản phẩm: tên, mô tả, ảnh kèm chữ, thương hiệu và logo, danh mục, SKU, `gtin` (mã vạch đúng dạng GTIN), cân nặng, kích thước, giá, tiền tệ, `sale_status`, `updated_at`. Còn hàng hay
  không: hỏi `inventory`; điểm đánh giá: `orders`.
- `content::api` thêm `Content::websites` và hai trường `key`, `url` của `SiteUnits`: khoá, nút, địa chỉ của các website mà khách khai ở `content.sites`. Chỉ thêm, có thân mặc định, nên module khác không phải sửa.
- **Ảnh** lấy qua MỘT hàm (`ProductImages::public`), mỗi lần đọc, không lưu gì: trả `width`, `height`, `sizes` cho `srcset`. **Đóng ảnh theo bản ghi** (`closing.rs`), cùng luật với `content`: sản phẩm vào thùng rác, danh mục bị ẩn (cả nhánh dưới nó) thì
  ảnh thôi mở được bằng địa chỉ riêng, khôi phục hay hiện lại thì mở; xoá hẳn thì đóng hẳn. Hàng khác còn dùng ảnh đó thì ảnh ở lại. Ngừng bán thì KHÔNG đóng, vì trang còn mở. Bỏ một ảnh khỏi hàng còn đó chỉ là sửa: file vẫn như người tải lên để. Danh mục
  đang ẩn mà ảnh còn riêng tư thì ảnh không bị giữ, để công khai trước lúc hiện; công khai ảnh SAU khi đã gắn vào danh mục ẩn thì ảnh mở ngay (lệnh của người tải lên, `files` không báo cho `catalog`).

### Code giống `content`

- Slug, bỏ dấu, cách khai ngôn ngữ, phạm vi theo nút: ở crate `modules-common` (mục "Crate dùng chung").

### Khi module từng tắt (28/12/2026)

- Module tắt với một khách (gói chưa có nó lúc tách là ca thường gặp) thì core bỏ mọi event tới lúc đó. Bật lại thì core xếp job `catalog.catch_up` (`Manifest::after_missed_events`), chạy trong vòng `AUTOXIDE_JOBS_BLOCKED_DELAY_SECONDS` (mặc định một giờ). Core không nói đã lỡ event nào, nên job làm mọi việc mà một lượt
  tách, một lượt gộp, một lần dời nút để lại; việc nào cũng đọc tình trạng lúc này, chạy lại không đổi gì.
- **Tách hay gộp không cần biết:** nơi áp dụng của lệnh ẩn được sửa theo từng dòng (nút ghi trong dòng còn thuộc cây của khách này không), nên job làm bù và lượt nghe event dùng chung một hàm.
- **Không hở trong lúc chờ:** lệnh ẩn "mọi website" mang nút của khách cũ được coi là áp dụng cho cả khách nhờ cờ ghi trong dòng; lệnh của chính nhánh hay của một nút trên nó thì nằm ở nút gốc của khách mới. Vì vậy trang trả 451 ngay từ yêu cầu đầu tiên, dù lệnh đặt ở độ sâu nào (có test mọi độ sâu, có và không có module trong gói).
  Khách chưa từng bật module mà gộp về, kể cả dưới một nút khác, thì lệnh của nó vẫn theo về nhánh đó (`relocation/merging.rs`).
- **Giới hạn:** tin tồn kho lỡ trong lúc tắt không hỏi lại được từ đây (`catalog` không gọi `inventory`): sau khi bật lại thì gọi `POST /inventory/replay`.

### Khi có dòng hỏng hay lệnh chen nhau (28/12/2026)

- Lượt ghi sổ giá gặp một sản phẩm không ghi được thì ghi hết các sản phẩm khác rồi mới báo lỗi, để core chạy lại. Hết lượt chạy lại mà vẫn hỏng thì thử tiếp mỗi 6 giờ tới khi ghi được: hết hỏng là tự ghi bù, không cần ai xếp việc. Giá người mua trả không đợi việc này.
- Gợi ý thương hiệu xét từng lô 200 hãng khớp chữ tới khi đủ, trong giới hạn thời gian của câu trả lời, không dừng ở 20 hãng đầu.
- Combo có món mà nút của combo không còn thấy (nút vừa dời chỗ) thì không có dòng trong bảng giá theo giờ, nên cả website của cả khách cũng không bán nó; dời về hay thay món thì bán lại.
- Địa chỉ cũ của thứ mà luật cấm trưng bày giữ chỗ như địa chỉ của thứ có lệnh ẩn (`catalog.address_reserved`).

### Căn cứ pháp lý (do AI rà 23/12/2026)

Không phải ý kiến pháp lý. [G]: đã đọc bản Công báo, bản ký hay cổng Chính phủ, bộ; [C]: bản chép toàn văn (hethongphapluat.com), chưa đối chiếu bản gốc; "suy luận": luật không viết nguyên câu.
NĐ 52/2013, NĐ 85/2021 (thương mại điện tử) hết hiệu lực 01/7/2026; NĐ 43/2017, NĐ 111/2021 (nhãn hàng hoá) hết hiệu lực 23/01/2026.

| Văn bản, điều (hiệu lực) | Nội dung | Module phải làm |
| --- | --- | --- |
| Luật TMĐT 122/2025/QH15 Điều 16 khoản 1 điểm b, c (01/7/2026) [G] | Công khai chất lượng, nội dung bắt buộc của nhãn (trừ ngày sản xuất, hạn dùng, số lô, số khung, số máy) và giấy tờ của ngành có điều kiện | K2: chặn mở bán khi thiếu; trang công khai trả đủ |
| Luật TMĐT Điều 16 khoản 1 điểm d [G]; NĐ 37/2026/NĐ-CP Điều 41 khoản 6 điểm c (23/01/2026) [C] | Thông tin hàng đã đăng truy cập được ít nhất 01 năm từ lúc đăng; chủ nền tảng giữ dữ liệu nhãn ít nhất 05 năm | K0: sản phẩm từng mở bán không xoá được. K4: trang của hàng ngừng bán vẫn mở được. K11: giữ bản đã đăng, 12 và 60 tháng từ lúc bị thay |
| NĐ 147/2024/NĐ-CP, NĐ 333/2026/NĐ-CP, Luật TMĐT: gỡ thông tin vi phạm (điều khoản, nguồn: mục ẩn vì lý do pháp lý của `content`) | Gỡ trong 24 giờ khi cơ quan yêu cầu (06 giờ khi khẩn cấp), giữ thông tin xử lý; khiếu nại: hạn nội bộ 48 giờ | K11: 451, sổ, hạn tính từ lúc nhận |
| NĐ 248/2026/NĐ-CP Điều 8 khoản 1, Điều 9 (01/7/2026) [G] | Nói rõ giá đã gồm hay chưa gồm thuế, phí giao, chi phí khác; công khai giới hạn thời gian, khu vực, tuổi, số lượng | K0: mọi giá công khai có `tax_included`; website ghi "chưa gồm phí giao hàng". K2: giới hạn mua, tuổi |
| Luật Giá 16/2023/QH15 Điều 29 [G, văn bản hợp nhất 25/VBHN-VPQH] | Giá niêm yết đã gồm thuế, phí, lệ phí, bằng Đồng Việt Nam (trừ pháp luật ngoại hối), áp cả trên trang điện tử; không bán cao hơn giá niêm yết | K0: giá VND chưa gồm thuế thì không mở bán được; tiền tệ mặc định VND. Khách ở Việt Nam đổi `catalog.currency` sang ngoại tệ là việc người vận hành phải chặn (chưa kiểm nguyên văn TT 32/2013/TT-NHNN Điều 3, 4 và Pháp lệnh ngoại hối). `orders`: không thu cao hơn giá niêm yết |
| NĐ 37/2026/NĐ-CP Điều 32–49, 97, 98, Phụ lục I (23/01/2026) [G] | Nhãn tiếng Việt: tên, bên chịu trách nhiệm (tên, địa chỉ, vai trò), xuất xứ, nội dung theo 69 nhóm hàng; bán trực tuyến phải công khai toàn bộ. Hàng đã qua sử dụng, thực phẩm tươi không bao bì… được miễn (Điều 35 khoản 2) | K2: đủ 69 nhóm, chép nguyên văn; miễn ghi nhãn kèm lý do |
| Luật Đầu tư 143/2025/QH15 Điều 6 (01/3/2026) [G]; Luật 24/2026/QH16 thêm điểm m (01/01/2027) [G] | Hàng cấm kinh doanh, gồm thuốc lá điện tử, thuốc lá nung nóng; từ 01/01/2027 cả khí N2O để hít | K2: các nhóm `banned-…`, không mở bán được |
| Luật 55/2026/QH16 Điều 1 khoản 1, 3 [G]; Luật Quảng cáo 16/2012/QH13 Điều 7 khoản 1, 2 [C, bản 2012; chưa đối chiếu bản sửa 75/2025/QH15] (đọc 24/12/2026) | Thuốc lá điện tử, nung nóng là "thuốc lá": cấm trưng bày trên mạng từ 01/7/2027; quảng cáo hàng cấm kinh doanh và thuốc lá đã bị cấm. Luật Thương mại 36/2005 Điều 120–123 (trưng bày hàng hoá): chưa đọc được nguyên văn | K2: `e-cigarettes-online` ẩn trang từ 24/12/2026; túi ngậm nicotine, shisha chặn bán và ẩn trang cùng ngày; đều sớm hơn luật (chủ dự án) |
| Luật 55/2026/QH16 [G]; Luật 09/2012/QH13 Điều 9 khoản 6 [G] | Cấm bán thuốc lá trên môi trường điện tử từ 01/7/2027 (trước ngày đó không tìm thấy câu cấm rõ ràng); không bán cho người chưa đủ 18 tuổi | K2: tuổi 18; hệ thống chặn bán và trưng bày sớm hơn luật, từ 24/12/2026 (chủ dự án) |
| Luật 44/2019/QH14 Điều 5, 16 (01/01/2020), NĐ 24/2020 [G]; NĐ 17/2020 Điều 17 khoản 2 [G] | Bán rượu, bia trực tuyến: ngăn người dưới 18 tuổi xem và mua, không nhận tiền mặt. Câu cấm bán rượu từ 15 độ qua mạng (NĐ 105/2017 Điều 7) đã bị bãi bỏ | K2: tuổi 18, khai tên và tuổi (`age_declaration`), `no_cash`; `orders`: không COD. NĐ 24/2020 Điều 6 còn nguyên văn 2020: NĐ 446/2026/NĐ-CP (18/12/2026, hiệu lực 01/3/2027) sửa nghị định này nhưng không chạm Điều 5, 6 (do AI rà 26/12/2026) |
| Luật Dược (hợp nhất 76/VBHN-VPQH) Điều 6 khoản 5, 17, Điều 42; NĐ 163/2025/NĐ-CP Điều 41 (01/7/2025) [G] | Cấm bán lẻ trực tuyến thuốc kê đơn, thuốc kiểm soát đặc biệt, thuốc hạn chế bán lẻ, vắc xin; thuốc khác phải hiện giấy đủ điều kiện kinh doanh, chứng chỉ hành nghề, thông tin thuốc | K2: phải chọn loại thuốc; giấy tờ hiện công khai |
| NĐ 37/2026 Phụ lục I [G]; NĐ 15/2018 Điều 6 (02/02/2018) [G] | Thực phẩm bảo vệ sức khoẻ phải có câu cảnh báo cố định và bản công bố đã đăng ký. NĐ 46/2026, NQ 66.13/2026 đang tạm ngưng theo NQ 15/2026/NQ-CP nên NĐ 15/2018 áp dụng | K2: câu bắt buộc theo nhóm, giấy tờ |
| NĐ 100/2014/NĐ-CP Điều 8, 10 (01/3/2015) [G]; TT 06/2011/TT-BYT Điều 3, 10 (01/4/2011) [G] | Sản phẩm thay thế sữa mẹ, bình bú, ty ngậm: câu bắt buộc, độ tuổi của trẻ; mỹ phẩm: số tiếp nhận phiếu công bố, có giá trị 5 năm (cách ghi số sau TT 34/2025 chưa đọc) | K2: câu cảnh báo, giấy tờ có hạn |
| Luật 19/2023/QH15 Điều 37 khoản 1 [G], Điều 38 khoản 3 [C] | Trước giao dịch từ xa phải cho biết giá, thuế, phí giao, xuất xứ, thời hạn sử dụng, bảo hành; thiếu thì khách được huỷ trong 30 ngày | K1, K2, K12 (hạn dùng, bảo hành). Suy luận: "12 tháng từ ngày sản xuất" là đủ, không cần ngày của từng lô |
| Luật Thương mại 36/2005/QH11 Điều 97, 100; Luật Quảng cáo Điều 8 khoản 9 [C] | Mức giảm so với giá bán bình thường ngay trước khuyến mại; cấm gây nhầm lẫn về giá | K5: giá gạch lấy từ giá đã áp dụng thật, không gõ tay; trả giờ bắt đầu, kết thúc của giá tạm thời. `promotions` theo cùng luật. Suy luận: giá gạch phải là giá đã áp dụng thật |

- **Mốc phải tra lại:** 28/02/2027 (hết hạn NQ 66.18/2026: giấy phép bán rượu, thuốc lá có thể áp lại); 01/3/2027 (bán thuốc qua phát trực tiếp, Luật 54/2026); 01/01/2027 (truy xuất nguồn gốc bắt buộc với hàng rủi ro cao: TT 31/2026/TT-BCT, NĐ 372/2026/NĐ-CP [G]; N2O để hít bị cấm); trước 01/3/2027 (NĐ 446/2026 sửa NĐ 24/2020; điều kiện
  giấy phép rượu, thuốc lá đang tạm bỏ theo NQ 66.18/2026/NQ-CP); 01/7/2027 (thuốc lá; luật sửa bốn luật gồm bảo vệ người tiêu dùng, chưa đọc). Trần giảm giá 50% nay ở TT 39/2025/TT-BCT Điều 4: việc của `promotions`.
- **Chưa xác minh, không có trong gói:** danh mục thuốc hạn chế bán lẻ (người bán tự chọn nhóm); thiết bị y tế loại B, C, D (NĐ 98/2021, chỉ đọc bản nhận dạng chữ); quy chuẩn đồ chơi trẻ em; hạn sử dụng: NĐ 37/2026 cho để ở từng sản phẩm còn Luật 19/2023 Điều 37 khoản 1
  điểm c kể vào thông tin trước giao dịch, nên K2 chỉ bắt buộc `han-dung` với thuốc.
- **Nguồn của gói luật** (13 văn bản, link Công báo hay cổng Chính phủ, đọc bản gốc): mục `sources` của `modules/catalog/src/rules/pack/vn.json`. NĐ 37/2026 đọc đủ các điều nêu trên từ PDF ký số của Công báo; các văn bản khác đọc những điều được dẫn.
- **Chưa kiểm:** trang sản phẩm của sữa thay thế sữa mẹ có bị coi là quảng cáo không (sữa này bị cấm quảng cáo, và cấm khuyến mại theo NĐ 239/2026); nghĩa vụ hiện số công bố mỹ phẩm trên trang bán; trang sản phẩm của rượu từ 15 độ có bị coi là quảng cáo (bị cấm, Luật 44/2019 Điều 5 khoản 7) không; văn bản hợp nhất của Luật 44/2019 và NĐ 24/2020 (không tìm thấy, vbpl.vn không mở được).
- **Nguồn đã đọc cho rượu, bia (26/12/2026):** congbaocdn.chinhphu.vn/CongBaoCP/VanBan/ `2020/2/30796/30126-1-2020255-25624-2020-nd-cp.pdf`, `2019/6/29251/27285-1-2019559-56044-2019-qh14.pdf`; datafiles.chinhphu.vn/cpp/files/vbpq/ `2020/02/24.signed.pdf`, `2026/12/446_2026_ndcp_18122026-signed.signed.pdf`.
- **Nguồn đã đọc:** congbao.chinhphu.vn/van-ban/ `luat-so-122-2025-qh15-468683.htm`, `nghi-dinh-so-248-2026-nd-cp-469983.htm`, `nghi-dinh-so-37-2026-nd-cp-468865.htm`, `luat-so-78-2025-qh15-45570.htm`,
  `nghi-dinh-so-372-2026-nd-cp-470605.htm`, `thong-tu-so-31-2026-tt-bct-469756.htm`, `nghi-dinh-so-239-2026-nd-cp-469871.htm`, `nghi-quyet-so-6618-2026-nq-cp-469585.htm`; datafiles.chinhphu.vn/cpp/files/vbpq/2026/ `3/25-vbhn-vpqh.pdf`,
  `12/luatso55luatsdbsluatpcthtl_final.signed.pdf`; moit.gov.vn (TT 39/2025); hethongphapluat.com cho các bản [C].

## Module `customers`

Khách mua hàng của cửa hàng: hồ sơ, sổ địa chỉ, nhóm, nhãn, ghi chú nội bộ; chương trình khách hàng thường xuyên (điểm, hạng); và phần chính người mua tự xem, tự sửa. Không có: tự phân khúc theo hành vi (xem "Việc sau phải nhớ"); lịch sử mua là của `orders`.

### Ranh giới

- **Tài khoản đăng nhập** là của core (`auth`, module giữ `user_id`, có thể trống). Khách vãng lai, khách nhân viên nhập tay không có tài khoản. Mỗi tài khoản nhiều nhất một hồ sơ trong một khách thuê (khoá duy nhất).
- **Tỉnh, xã** là của `address`: module kiểm mã lúc ghi rồi chép mã và TÊN lúc đó vào địa chỉ, nên sổ địa chỉ đọc được mà không gọi lại, và không đổi khi đơn vị hành chính đổi.
- **Người đăng ký bản tin, người bình luận, người gửi form** là của `engage`, không tự thành khách. Đồng ý nhận quảng cáo ở `engage` và `privacy`: `customers` không giữ, không chép. Có email trong hồ sơ KHÔNG phải là được gửi quảng cáo; nhập file cũng nói rõ điều đó.
- **Giá** là của `catalog`: nhóm khách chỉ giữ `price_list_id`. `orders` đọc nhóm qua `api::Customers` rồi đưa bảng giá vào `catalog`; bảng giá đã xoá hay tắt thì `catalog` trả giá chung.
- `api::Customers` chỉ có ba hàm: theo ID (tối đa 500, theo được ID đã gộp), theo tài khoản, một địa chỉ. Không kiểm quyền; `Debug` không in dữ liệu cá nhân. `Customer` mang cả nhóm lẫn hạng; bảng giá của người mua hỏi qua `Customer::price_list_id()` (của nhóm trước, rồi của hạng).
- `api::Loyalty` là phần điểm mà `orders` gọi (mục "Chương trình khách hàng thường xuyên").

### Dữ liệu

| Bảng | Giữ gì |
| --- | --- |
| `customers_customer` | Hồ sơ, thuộc một nút (`org_id`), nhiều nhất MỘT nhóm |
| `customers_contact` | Ai đang giữ một email / số. Khoá chính (khách thuê, loại, giá trị) là chỗ duy nhất chống trùng. `self_typed`: chủ tài khoản tự gõ, chưa ai kiểm |
| `customers_address` | Sổ địa chỉ, tối đa 50; một mặc định giao hàng, một mặc định hoá đơn |
| `customers_group`, `customers_label`, `customers_customer_label` | Nhóm (một khách một nhóm, vì nhóm quyết giá: hai nhóm là hai giá), nhãn (nhiều, tối đa 50) |
| `customers_note` | Ghi chú nội bộ, tối đa 500 mỗi khách |
| `customers_merged` | ID hồ sơ đã gộp → hồ sơ còn lại; luôn một bước |

- **Khoá:** dòng khách (theo ID) → nhóm / nhãn → dòng con. Gộp A vào B và B vào A cùng lúc thì chờ nhau, không kẹt. Ngoại lệ: lấy lại email, số tự gõ (`contacts::suspect`) khoá dòng khách đang giữ SAU dòng giữ, vì chưa đọc dòng giữ thì chưa biết là ai; PostgreSQL có thể báo kẹt, lệnh tự chạy lại.
- **Nhóm, nhãn ở nút trên hay cùng nút với khách mới gán được.** Câu trả lời chỉ mang ID nhóm, nhãn: đổi tên nhóm không đổi phiên bản của từng khách, nên kèm tên thì `ETag` cũ nói sai.
- **Hai phiên bản của một hồ sơ:** `updated_at` cho nhân viên, `profile_updated_at` cho người mua (chỉ đổi khi thứ họ thấy đổi). Một phiên bản chung thì người mua đoán được mình vừa bị chặn hay gắn nhãn, và bị 412 vô cớ.
- **Không giữ** mã số thuế, ảnh, tài khoản ngân hàng: chưa có việc nào ở đây cần. Số giấy tờ tuỳ thân của hội viên: tắt sẵn, vì sao có thì xem "Luật của chương trình".

### Chương trình khách hàng thường xuyên

Người mua tham gia thì tích điểm từ đơn đã hoàn tất, dùng điểm để bớt tiền đơn sau, và lên hạng theo chi tiêu. **Điểm không phải tiền:** không đổi ra tiền mặt, không chuyển cho người khác, không mua được bằng tiền; module không giữ đồng nào của người mua.

| Bảng | Giữ gì |
| --- | --- |
| `customers_loyalty`, `customers_loyalty_version`, `customers_loyalty_tier` | Chương trình (một cho cả khách thuê) và các bộ quy tắc có ngày bắt đầu, mỗi bộ có các hạng của nó. `tier_id` không đổi qua các bộ |
| `customers_member` | Hội viên: số dư, hạng, hạn giữ hạng |
| `customers_points_entry` | Sổ cái cho người đọc: chỉ ghi thêm, cộng lại là số dư |
| `customers_points_fact` | Các việc đã xảy ra, để máy tính lại sổ từ đầu: đơn dùng điểm, điểm quay về, nhân viên sửa, rời, gộp hồ sơ |
| `customers_points_bucket` | Ngăn điểm: (lần tham gia, giá trị một điểm, tiền tệ, ngày hết hạn) → còn bao nhiêu. Là kết quả, tính lại được từ hai bảng trên dưới |
| `customers_points_order` | Mỗi đơn của hội viên một dòng: quy tắc chép lúc đặt, đã dùng, đã trả, đang được hưởng bao nhiêu, vào sổ lúc nào |
| `customers_points_mark` | Lần đặt đã bị bỏ trước khi lệnh lấy điểm của nó tới; sống 7 ngày |
| `customers_tier_change` | Lịch sử hạng |

**Quy tắc**

- Mỗi bộ quy tắc có ngày bắt đầu (giờ Việt Nam); tới ngày rồi thì không sửa, không xoá, muốn đổi thì soạn bộ cho ngày sau. Bộ đầu tiên được bắt đầu hôm nay. Tối đa 20 bộ chờ, 10 hạng mỗi bộ. Vì sao: hội viên dựa vào điều đã công bố (NĐ 81/2018/NĐ-CP Điều 18, 22).
- **Điểm giữ giá trị và hạn của lúc nhận.** Đổi quy tắc hay gộp khách thuê không đổi điểm đã có. Đơn đã đặt tính theo quy tắc, hạng của lúc đặt.
- Một chương trình cho cả khách thuê, nên soạn quy tắc và xem báo cáo xét quyền ở nút GỐC.
- **Bộ quy tắc nào cũng phải nói ngày kết thúc** (`ends_on`, LTM Điều 97). Quá ngày đó mà không có bộ mới thì chương trình ngừng: không nhận người mới, đơn mới không tích, điểm đã có vẫn dùng được tới hạn của nó, không ai lên hạng nữa, và bảng giá của hạng hết áp dụng (giá đó là quyền lợi của chương trình). Hạng đang có còn tên tới hết hạn giữ, nên chương trình khuyến mại nhắm vào hạng vẫn nhận ra họ. Hạn giữ hạng là hạn TRONG chương trình đó: bộ mới bắt đầu sau `ends_on` có thể không còn hạng ấy, và hội viên mất nó từ ngày bộ mới chạy.
- **Bộ mới không được lấy bớt điều bộ trước đã hứa** (`loyalty/promises.rs`). Vì bộ mới bắt đầu ngay ngày mai được, chỉ cấm sửa bộ đang chạy là chưa đủ. So từng cặp bộ liền nhau, kể từ bộ đang chạy: trong thời gian bộ trước đã công bố thì ngày kết thúc, mức tích, giá trị điểm, hạn điểm, cách xét hạng, mức và quyền lợi từng hạng không được kém đi, và ở mức chi tiêu nào thì hạng đạt được cũng không kém trước (hạng mới chen vào không được kém hạng dưới nó); sau ngày đó thì chỉ còn
  ba điều quyết định điểm đã có dùng được không (tiền tệ, mức tối thiểu, mức tối đa của đơn). Kém đi thì từ chối và nêu từng trường; luật cho phép (bất khả kháng, cơ quan nhà nước yêu cầu) thì gửi kèm `worse_reason`, lý do nằm lại ở bộ đó, nhân viên thấy, người mua không. Chen, sửa hay xoá một bộ mà làm bộ ĐỨNG SAU thành kém đi thì cũng từ chối, kể cả khi bộ đó đã có `worse_reason`: lý do cũ chỉ nói về điều nó đang lấy bớt, không che điều khác hay phần lấy bớt thêm, và không che cả việc kéo dài bộ trước (điều bị lấy bớt mất lâu hơn). Muốn vậy thì xoá bộ đứng sau, làm việc kia, rồi thêm lại nó với lý do mới. Hạng chỉ có ở bộ vừa xoá thì khi thêm lại là hạng mới, `tier_id` mới: chương trình khuyến mại nhắm vào ID cũ phải trỏ lại.
  So TỪNG điều một, không bù trừ: điểm giá gấp đôi mà tích bằng một nửa, hay kỳ xét ngắn đi mà ngưỡng giảm sâu, vẫn bị coi là lấy bớt (chọn phía chặt: người được lợi và người bị thiệt có thể là hai người khác nhau).
  Không so được: thể lệ và quyền lợi viết bằng chữ (chỉ biết là mất khi chữ quyền lợi của một hạng bị bỏ trống), và bảng giá khác thay bảng giá cũ có đắt hơn không.

**Tham gia: tuổi và số giấy tờ** (`loyalty/joining.rs`)

- **Hỏi ngày sinh TRƯỚC khi ghi bất cứ gì**, dưới 16 tuổi thì từ chối: chưa có chỗ ghi lời đồng ý của người giám hộ. Ngày sinh gửi lên chỉ để tính tuổi, không giữ; chỉ giữ ngày người đó đủ 18 (`adult_on`), ai đã đủ thì ghi ngày khai. Hồ sơ đã có ngày sinh thì không hỏi lại. Ngưỡng 16, 18 là dữ liệu có ngày hiệu lực (`loyalty/law/vn.json`).
  Tuổi do họ tự khai, module không kiểm giấy tờ; đã khai thì người mua không tự sửa cho lớn hơn được, nhân viên sửa được (ở hồ sơ, hay ngay ở lệnh cho tham gia: khi đó ngày sinh khác đang ghi ở hồ sơ cũng được sửa theo, không thì lần sau hồ sơ lại khoá họ). AI agent hay hệ thống khác (API key loại dịch vụ, app) gọi thay thì ngày sinh nó gửi chỉ như lời tự khai. Mọi đường khai lại (gửi lại lệnh tham gia, rời rồi vào lại, sửa hồ sơ, gộp hồ sơ) đều tin bên nói họ NHỎ tuổi hơn; vì vậy người rời lúc chưa đủ 18 vẫn được nhớ ngày đủ tuổi, tới ngày đó thì quên. Gộp hai hồ sơ có hai ngày sinh thì hồ sơ còn lại giữ ngày NHỎ tuổi hơn, trừ khi người gộp chọn ngày của hồ sơ mất đi (`take: ["birth_date"]`). Ngày đúng là ngày lớn tuổi hơn ở hồ sơ CÒN LẠI thì gộp chiều ngược lại với `take`, hay gộp xong rồi nhân viên gửi lại lệnh cho tham gia với ngày đúng: lệnh đó chạy được cả khi cửa hàng đã tắt thu ngày sinh. Chưa tham gia lần nào thì họ vẫn tự sửa được ngày sinh ở hồ sơ trước khi tham gia: lời tự khai chỉ chắc tới thế.
- **Bia chỉ dành cho người đã biết là đủ 18:** người chưa đủ, hay chưa ai hỏi tuổi (nhập từ hệ thống cũ), thì món bia không tích điểm, không trả bằng điểm; món khác vẫn như thường. Xét theo tuổi lúc đặt. Rượu, và bia từ 15 độ, thì cấm với mọi người: nhóm hàng không có nồng độ, nên bia từ 15 độ phải được xếp vào nhóm rượu.
- **Số giấy tờ tuỳ thân: thu sẵn và bắt buộc khi tham gia**, vì NĐ 81/2018 Điều 14 viết "phải bao gồm". Tắt được bằng `customers.collect_identity_number`; chỉ nên tắt khi đã xét là chương trình không thuộc Điều đó. Tắt thì không nhận số mới; số đã thu còn tới khi khách rời hay bị xoá.
- Số được mã hoá bằng khoá của server (`Sealer`), buộc vào khách thuê và ID khách; database chỉ có thêm bốn ký tự cuối. Không API, tool, file xuất, log nào trả số đầy đủ, trừ bản xuất dữ liệu cá nhân cho chính người đó. Gộp hồ sơ, tách / gộp khách thuê thì mã hoá lại. **Mất khoá của server là mất số này**, không mất điểm.
- Người đã là hội viên mà thiếu số (nhập từ hệ thống cũ, vào lúc đang tắt) vẫn là hội viên; `identity_number_missing` cho giao diện biết để hỏi thêm. Gửi lại lệnh tham gia thì chỉ bổ sung số và tuổi.
- Hội viên hoá ra chưa đủ 16 tuổi: lệnh ghi tuổi bị từ chối và câu trả lời nói việc phải làm (cho họ rời chương trình, xoá dữ liệu); module không tự xoá.
- Nhập số dư mà cho người mới tham gia (`enrol`) thì phải xác nhận đã kiểm tuổi (`ages_checked`).

**Điểm**

- Phải tự tham gia (hay nhân viên ghi là họ đã đồng ý) mới tích điểm. Đơn đặt trước khi tham gia, đơn của khách vãng lai không tính.
- Tích khi đơn HOÀN TẤT và đã trả đủ tiền, trên tiền hàng sau mọi khoản giảm, đã gồm thuế, không tính phí giao; làm tròn xuống một lần cho cả đơn. Trả hàng, hoàn tiền, đảo khoản đã ghi: tính lại số ĐÁNG có của cả đơn rồi ghi phần chênh.
- Hết hạn vào cuối tháng thứ N sau tháng nhận (`expiry_months`, bỏ trống: không hết hạn). Nhận là ngày điểm vào sổ, tức khi đơn đã hoàn tất VÀ trả đủ: trả tiền muộn thì vẫn đủ hạn. Đảo khoản tiền rồi ghi lại thì hạn vẫn là hạn cũ, để sửa sổ tiền không làm sống lại điểm đã hết hạn. Dùng điểm sắp hết hạn trước.
- **Số dư chỉ tuỳ vào dữ kiện** (`loyalty/purse.rs`), không tuỳ các lần sửa một đơn cũ tới theo thứ tự nào. Điểm vào sổ lúc nào thì mang lúc đó: hai đơn cùng xong một ngày thì đơn vào sổ trước bù nợ trước. Việc mới thì làm thẳng trên túi. Việc cũ đổi (trả hàng, huỷ, đảo tiền, gộp hồ sơ) thì tính lại cả túi từ đầu theo thứ tự thời gian, với con số của hôm nay: món đã trả thì như chưa từng mua, đơn đã huỷ thì như
  chưa từng dùng điểm; rồi ghi phần chênh vào sổ cái (dòng `expire`, `forfeit` dương là phần tính lại). Đã thử cách nhớ từng phần "đã đòi", "đã bỏ qua" và bỏ: hai đường đi tới cùng một tập đơn ra hai số dư. Test so túi đang có với túi tính lại sau MỌI kịch bản.
- Mỗi việc nhớ NGÀY đã dùng để bỏ điểm quá hạn (`on_day`), không suy từ giờ ghi: lệnh có thể lấy ngày rồi chờ khoá qua nửa đêm, và giờ ghi bị đẩy lên khi đồng hồ các máy chủ lệch nhau.
- **Đòi lại điểm đã tiêu thì số dư âm;** điểm có sau bù trước, còn nợ thì chưa dùng được điểm. Mọi món nợ cùng tiền tệ gộp lại rồi bù theo TIỀN; bù xong mà khách còn điểm thì phần nợ lẻ, không đáng một điểm, không khoá điểm và không ăn vào điểm có sau, chỉ được nhớ để cộng vào món nợ SAU (hay trừ vào điểm mất đi khi khách rời). Khoá thì vài trăm đồng nợ khoá cả số điểm lớn; bỏ hẳn thì ai tiêu điểm làm nhiều đơn nhỏ sẽ khỏi trả nợ. Trả nợ lớn bằng từng điểm nhỏ thì phần lẻ được nhớ, không xoá được cả món nợ. Điểm đã hết hạn thì không đòi lại.
- Điểm về vì đơn huỷ hay trả hàng: thời gian bị đơn giữ không tính vào hạn. Hạn cũ đã qua thì còn đúng số ngày nó còn lúc đặt, nhiều nhất 30 ngày. Cùng những điểm đó chỉ được dời hạn ba lần, sau đó giữ hạn đã có: đặt rồi huỷ mãi không làm điểm sống mãi. Dòng sổ ghi hạn của phần quay về, và sáng hôm sau người mua có tin báo nếu hạn đó đã gần.
- **Mỗi lần tham gia là một lần riêng** (`era`): ngăn điểm và đơn mang lần của chúng. Rời là đóng ngăn, nên trả hàng, huỷ, đảo tiền của đơn đặt trước lúc rời không chạm tới điểm có sau khi vào lại (hay điểm của hồ sơ mà nó gộp vào), trừ khi điểm của đơn đó đã tiêu: lúc đó là nợ, và nợ thì còn.
- Rời chương trình: mất điểm, mất hạng, đơn đang đi dở (hay hoàn tất mà chưa trả đủ tiền) không tích, điểm của đơn huỷ sau đó chỉ bù nợ chứ không về; nợ thì còn, để không ai rời rồi vào lại mà xoá nợ. Vào lại thì hạng xét ngay trên chi tiêu trong kỳ, kể cả đơn trước lúc rời: đó là đơn thật của họ.
- **Trả điểm theo TIỀN, không theo số điểm:** một đơn có thể dùng điểm của hai giá trị. Trả một món thì điểm về đáng đúng số tiền điểm đã bớt cho món đó, phần không đủ một điểm chờ lần trả sau. Vì vậy trả hai món một lượt hay hai lượt có thể ra số ĐIỂM khác nhau (nhiều điểm nhỏ thay cho ít điểm lớn), nhưng cùng số tiền.

**Điểm trên đơn**

- `orders` hỏi `Loyalty::price_points` khi tính giá, gọi `open_order` ở bước `placing` (lấy điểm), `drop_order` khi bỏ lần đặt, `order_changed` khi có event về đơn. `customers` không phụ thuộc `orders` (ngược lại mới đúng), nên `orders` cắm `Purchases` vào để trả lời "đơn này đang ở đâu". Core không cho nghe event của
  một module có thể vắng mặt, nên `orders` nghe event của chính nó rồi gọi sang.
- **Không tin thứ tự event:** mỗi tin là một lần hỏi lại rồi khớp sổ. Tin tới hai lần, tới muộn, lộn xộn, hay lệnh bỏ tới trước lệnh lấy đều ra một sổ. Câu trả lời của `orders` mang phiên bản của đơn: cũ hơn thứ sổ đã khớp thì bỏ qua, vì hỏi trước mà ghi sau là chuyện thường. Báo mà lỗi thì `orders` xếp job `orders.tell_points` để kể lại, chứ không để event lỗi: core giao một event cho cả module một lượt, lỗi ở điểm là thư báo đơn không đi. Mỗi giờ dọn lần đặt đã đứt; mỗi ngày khớp mọi đơn chưa xong và đơn hoàn tất trong 45 ngày qua. Gộp khách thuê, hay một trong hai module vừa chạy lại sau khi bị tắt, thì đi lại mọi đơn, từng chặng một phút và nhớ chỗ đã tới (`loyalty/walk.rs`).
- **Thứ tự:** khuyến mại, giảm tay, rồi điểm, rồi phí giao. Điểm chỉ lấy phần chỗ mà hạn mức của luật còn cho ở từng món; không trừ vào phí giao. Trừ TRƯỚC thuế, như chiết khấu thương mại. **Nhân viên hạ giá một đơn SAU khi đặt** (`/lower-price`: đền hàng lỗi, sửa giá sai) thì không bị hạn mức này chặn, dù đơn có trả bằng điểm: đó là thoả thuận giá của riêng một đơn, không phải khuyến mại công bố, và cần quyền
  `orders.discount`. Lúc ĐẶT thì khoản giảm tay vẫn chiếm chỗ trước, điểm lấy phần còn lại.
- **Mọi khoản lấy điểm khoá dòng khách.** Hai đơn tranh một số dư: đơn sau nhận `customers.points_changed`, không giữ hàng, không để lại gì.
- Nhân viên tiêu điểm hộ cần `customers.points.redeem` ở nút của khách; AI agent thì không được, dù có quyền.

**Hạng**

- Xét theo chi tiêu hay điểm tích được trong `tier_months` tháng gần nhất. Lên ngay khi đủ; xuống chỉ sau khi hết hạn giữ (`tier_keep_months`), dù trả hàng hay quy tắc mới khó hơn. Nhân viên đặt hạng tới một ngày, có lý do.
- **Hạng tự đạt và hạng đặt tay nhớ riêng** (`earned_*`, `given_*`), người mua hưởng cái cao hơn. Bỏ hạng đặt tay hay nó hết hạn thì về đúng hạng tự đạt với hạn giữ của nó; nhân viên không hạ được hạng khách đã đạt. Mỗi lần xét tính ra hạng cuối rồi ghi một lần: một dòng lịch sử, nhiều nhất một thông báo; gửi lại cùng một lệnh thì không đổi gì.
  Hạng lên vì nhân viên đặt thì báo bằng `customers.tier_given`, không nói là nhờ mua sắm.
- **Giá của hạng không áp cho hàng luật cấm khuyến mại** (rượu, thuốc lá, thuốc, sữa thay thế sữa mẹ; bia với người chưa biết là đủ 18), kể cả combo có món đó: người ở hạng nào cũng trả giá chung. `Customer::price_list_for` trả lời theo nhóm hàng, `orders` và `promotions` cùng hỏi nó. Giá sỉ của NHÓM khách không phải khuyến mại nên không bị bớt.
- Hạng cho: hệ số tích điểm (`earn_percent`, 100 đến 1000), bảng giá, và quyền lợi bằng chữ. `promotions` nhắm được chương trình vào hạng: `group_ids` nhận cả `tier_id`.
- Hạng là một phép cộng và so sánh theo quy tắc đã công bố, người mua xem được số của mình (`measured`, còn thiếu bao nhiêu), và có người sửa được. Không đoán gì về người đó.

**Gộp hồ sơ** chỉ cần `customers.merge`, không đòi thêm quyền sửa điểm: gộp không sinh ra điểm nào (tổng giữ nguyên, có dòng sổ), người giữ quyền này vốn đã đổi được chủ của cả hồ sơ, và phải tự xác nhận đã kiểm đúng người. Điểm cộng lại, nợ bù vào, đơn và lịch sử theo sang, giữ hạng cao hơn rồi xét lại trên chi tiêu cộng của cả hai. Khoá của lệnh điều chỉnh, của file nhập đi theo, nên gửi lại vẫn không cộng hai lần. Đơn đặt trước lúc gộp mà không có trong sổ (người đặt lúc đó chưa tham gia, hay đã rời) thì không tính, kể cả khi đi lại mọi đơn sau này.

**Gói của khách thuê bỏ `customers`** (28/12/2026): người mua không dùng được điểm hay giá hạng cho đơn mới, vì lúc đó cửa hàng không mở được trang nào để xem hay sửa điểm, và việc hằng ngày (hết hạn điểm, xét hạng) không chạy.

- Không chào điểm, đặt đơn có điểm thì 409 `customers.points_not_usable`; người mua coi như không có hạng: không giá hạng (ở `orders` lẫn phần tính thử của `promotions`), và chương trình khuyến mại nhắm vào hạng cũng không nhận ra họ. Nhóm khách, bảng giá của nhóm, chặn bán, tuổi giữ nguyên.
- Đơn đã đặt thì làm tới cùng: lần đặt đang dở, đã được nhận điểm, thì vẫn lấy được điểm (mới xem trước mà chưa bấm đặt thì không), huỷ hay trả hàng thì điểm về, xong thì tích. Điểm còn trong sổ, gói có lại module thì dùng tiếp, **nhưng hạn của điểm vẫn chạy** và lúc đó không có tin báo sắp hết hạn: người vận hành phải để cửa hàng báo hội viên dùng điểm TRƯỚC khi đổi gói (NĐ 81/2018 Điều 22). Không tự dời hạn: module đã ra khỏi gói thì không được giao tin nào về gói nữa.
- Hội viên mua hàng trong lúc đó vẫn được ghi đơn để tích điểm, theo cả hệ số của hạng họ đang giữ: thể lệ đã công bố với họ còn hiệu lực, và điểm chỉ dùng được khi gói có lại module. Muốn dừng tích thì cho chương trình kết thúc trước khi đổi gói.
- Gói vừa có lại thì hạng đã quá hạn giữ còn được hưởng tới lượt đầu ngày kế tiếp, có thể gần một ngày: core không xếp lượt hằng ngày cho khách thuê mà gói không có module, nên không có lượt nào để chạy bù ngay.
- `customers` tự hỏi gói ở đúng hai câu trả lời đó (`loyalty::orders::Plan`), không để từng bên gọi phải nhớ: hồ sơ khách (`by_account`, `customers`) và điểm nằm chung một câu trả lời với thứ vẫn phải trả lời như tên, chặn bán, tuổi.

**Tách / gộp khách thuê:** điểm, hạng đi theo KHÁCH, không theo đơn.

- Quy tắc được chép sang bên mới, từ đó mỗi bên sửa bản của mình. Khi gộp, chương trình của khách thuê NHẬN ở lại; điểm sang nguyên số, nguyên giá trị; hạng xét lại theo quy tắc ở đó.
- Khách một bên, đơn một bên: bên giữ khách không hỏi được đơn, nên **giữ điểm lại chứ không đoán**: chưa trả điểm của đơn đã huỷ bên kia, chưa tích, chưa đòi. Gộp về thì core báo `kernel.relocation_finished` và mọi đơn được khớp lại một lượt.
- Lần đặt đứt giữa chừng mà nút bán không còn ở đây cũng vậy: nó có thể đã thành đơn ở bên kia.

**Người vận hành và cửa hàng phải làm**

- Trước khi mở: soạn thể lệ (`terms`) đủ điều luật buộc công khai (bảng dưới), và cho website có trang `/account/membership`, trang công khai của chương trình (`GET /customers/public/loyalty`), ô dùng điểm ở bước đặt hàng.
- Bảng giá của hạng không nên thấp hơn nửa giá mọi người trả: module không tự nâng giá đó lên, chỉ không cho điểm hay khuyến mại giảm thêm.
- Chi phí khách tự chịu, nếu có, và cách liên hệ khi thắc mắc: ghi vào `terms`.
- Trang tham gia hỏi ngày sinh và số giấy tờ khi `GET /customers/public/loyalty` nói cần (`min_age`, `identity_number_required`), và nói rõ vì sao hỏi.
- Soạn bộ quy tắc kế tiếp TRƯỚC `ends_on` của bộ đang chạy, để chương trình không ngừng giữa chừng. Bộ mới nối tiếp hạng cũ thì gửi `tier_id` của từng hạng; quên thì bị coi là bỏ hạng và bị từ chối.
- Bán bia từ 15 độ thì xếp vào nhóm rượu ở `catalog`.
- Giữ khoá bí mật của server cùng bản sao lưu: phục hồi database mà thiếu khoá thì không mở được số giấy tờ, và bản xuất dữ liệu cá nhân của người có số sẽ báo lỗi.
- Theo dõi `GET /customers/loyalty/report`: phần đã trả lại so với tiền hàng trong 12 tháng. Module chặn quy tắc vượt 50%, nhưng tổng của chương trình CỘNG với khuyến mại khác thì cửa hàng tự lo.
- Tách: khách ở nút trên vẫn mua ở nhánh thì điểm ở lại với họ; khách đi theo nhánh mà còn đơn ở nút trên thì điểm của đơn đó treo tới khi gộp về, muốn trả ngay thì điều chỉnh tay (và nhớ khi gộp về đơn đó sẽ được khớp thêm lần nữa). Gắn lại bảng giá của hạng.
- Gộp: báo hội viên của bên vừa gộp là quy tắc và hạng từ nay theo bên nhận. Điểm hai bên khác giá trị vẫn dùng chung được. Quy tắc của bên nhận còn chờ ngày bắt đầu thì tới ngày đó điểm mới dùng được: muốn giữ quy tắc của bên kia thì xoá bộ đang chờ trước khi gộp.
- Cửa hàng rất nhiều đơn vừa gộp xong mà tách hay gộp tiếp: chờ các job `customers.loyalty_catch_up` chạy hết đã, vì core đợi việc đang chờ rồi mới dời, quá giờ thì lượt đó hỏng (không mất điểm).
- Job `customers.loyalty_catch_up` ở hàng đợi lỗi: một đơn không khớp được sau nhiều lần thử; sửa nguyên nhân rồi cho chạy lại.
- Gộp về: tài khoản người mua bị xoá ở bên này TRONG LÚC hồ sơ của họ ở bên kia thì lượt dọn mỗi đêm (mục "Vận hành") xoá hồ sơ, cả điểm, khi tài khoản không còn ở khách nào. Hồ sơ đã gỡ khỏi tài khoản, hay chưa từng có tài khoản, thì không lượt nào dọn: xem lại các yêu cầu xoá đã nhận trong lúc tách rồi xoá hồ sơ tương ứng.

**AI agent:** lệnh sửa điểm chờ người duyệt, nhưng agent được giao quyền nhập đơn, ghi nhận tiền và hoàn tất đơn ở `orders` thì đơn nó làm cũng sinh điểm, như đơn của nhân viên. Không muốn vậy thì đừng giao agent quyền ghi nhận tiền (`orders.payments.write`).

**Combo có món bị cấm** (rượu, thuốc lá; bia với người chưa biết là đủ 18): cả combo không trả bằng điểm được, vì giá combo là một con số; tích điểm thì tính phần của các món còn lại.

**Giới hạn:** với khuyến mại mua X tặng Y, giá trị quà chia đều vào giá cả bộ, nên món đang có giá hạng có thể chạm mức giảm tối đa và nhận ít điểm hơn: người ở hạng khi đó trả thêm tiền mặt nhưng còn nguyên số điểm chưa dùng, và không bao giờ trả đắt hơn người thường khi không dùng điểm; hạng hết hạn giữ thì xuống ở việc đầu ngày, vài phút sau nửa đêm, và giữ nguyên nếu máy chủ đang dừng; tính lại túi đọc mọi đơn có điểm của MỘT khách, vài nghìn dòng thì vẫn nhanh; không hẹn ngày điểm bắt đầu dùng được; không có điểm cho việc khác ngoài mua hàng (sinh nhật, giới thiệu): nhân viên cộng tay; không tặng, không chuyển điểm giữa hai người; điểm chỉ trừ ở đơn cùng tiền tệ với chương trình. Danh sách hàng bị cấm theo `promotions`, nên thiếu những gì ở đó thiếu: vé xổ số, dịch vụ khám chữa bệnh và giáo dục công lập, hàng hạn chế kinh doanh chưa có nhóm riêng ở `catalog`; cửa hàng bán chúng thì đừng dùng chương trình cho các món đó.

### Luật của chương trình (do AI rà 27/12/2026)

Không phải ý kiến pháp lý. Đọc bản Công báo của ba văn bản đầu; phần ghi "suy luận" là luật không viết nguyên câu.

| Văn bản, điều (hiệu lực) | Nội dung | Module làm |
| --- | --- | --- |
| Luật Thương mại 36/2005/QH11 Điều 92 khoản 7 (01/01/2006) | Chương trình khách hàng thường xuyên là một hình thức khuyến mại | Cả chương trình theo luật khuyến mại |
| Luật Thương mại Điều 97 (hợp nhất 113/VBHN-VPQH) | Công khai tên hoạt động, thương nhân (tên, địa chỉ, điện thoại), thời gian, địa bàn, điều kiện, chi phí khách tự chịu; thời gian gồm "ngày bắt đầu, ngày kết thúc" | Trường bắt buộc của quy tắc, kể cả `ends_on`; `GET /customers/public/loyalty` trả đủ |
| NĐ 81/2018/NĐ-CP Điều 14 (15/7/2018; hợp nhất 55/VBHN-BCT, gồm NĐ 239/2026/NĐ-CP) | Xác nhận kịp thời, chính xác việc khách tham gia; thẻ, phiếu nêu tên thẻ, thông tin khách, điều kiện, số lượng hay trị giá mua làm căn cứ thưởng | Ghi thời điểm và cách tham gia; người mua xem được sổ điểm, căn cứ xét hạng |
| NĐ 81/2018 Điều 14 khoản 2 điểm a (do AI rà 28/12/2026, bản hợp nhất tới NĐ 239/2026); Luật 91/2025/QH15 Điều 3 | Thông tin khách trên thẻ "phải bao gồm" họ tên, số giấy tờ tuỳ thân; dữ liệu chỉ thu đúng phạm vi cần | Có luật đòi thì đó là căn cứ để thu: BẬT sẵn, tắt được. Mã hoá, chỉ hiện bốn ký tự cuối, xoá khi khách rời |
| Luật 91/2025/QH15 Điều 24; Luật Trẻ em 102/2016/QH13 Điều 1; NĐ 330/2026/NĐ-CP Điều 60 khoản 1 (19/8/2026) (do AI rà 28/12/2026) | Phải có quy trình xác minh tuổi trẻ em, và lời đồng ý của người đại diện khi xử lý dữ liệu của trẻ em; phạt 30–50 triệu đồng | Hỏi ngày sinh trước khi tham gia, dưới 16 tuổi thì từ chối. Hỏi tuổi bằng lời tự khai là quy trình tối thiểu (suy luận) |
| Luật Thương mại Điều 100 khoản 3, 4 (do AI rà 28/12/2026) | Không khuyến mại rượu, bia cho người dưới 18 tuổi; không khuyến mại thuốc lá, rượu, bia từ 15 độ dưới mọi hình thức | Bia chỉ cho hội viên đã biết là đủ 18 tuổi; rượu, thuốc lá không cho ai: không tích điểm, không trả bằng điểm, không có giá theo hạng. Chương trình ở `promotions` không giảm giá bia, không tặng bia cho khách mà cửa hàng BIẾT là chưa đủ 18 (`Customer::no_promotion_groups`) |
| NĐ 81/2018 Điều 5 (sửa bởi NĐ 239/2026/NĐ-CP, 26/6/2026); NĐ 98/2020/NĐ-CP Điều 33, từ 01/02/2027 là NĐ 444/2026/NĐ-CP Điều 30 (do AI rà 28/12/2026) | Điều 5 nay chỉ còn cấm khuyến mại thuốc KÊ ĐƠN; nghị định xử phạt vẫn phạt khuyến mại thuốc | Vẫn chặn cả thuốc không kê đơn, theo phía chặt, tới khi hai văn bản khớp nhau |
| NĐ 81/2018 Điều 17 khoản 2, Điều 21 khoản 2 | Hình thức này không phải thông báo, không phải báo cáo kết quả; chứng từ của chương trình thì phải lưu, không nêu số năm | Sổ điểm, quy tắc cũ, lịch sử hạng giữ tới khi hồ sơ bị xoá; chứng từ mua hàng ở `orders` theo hạn của nó |
| Luật Thương mại Điều 96 khoản 3; Luật 91/2025/QH15 Điều 19 khoản 2 (do AI rà 28/12/2026) | Làm đúng chương trình đã thông báo; xử lý không cần đồng ý thì phải có cơ chế giám sát | Quy tắc đã chạy không sửa được, mỗi thay đổi có dòng sổ, người làm và nhật ký đọc. Quy định nội bộ, người chịu trách nhiệm: việc của cửa hàng |
| NĐ 181/2025/NĐ-CP Điều 6 khoản 2 điểm e, Điều 14 khoản 2 (01/7/2025; do AI rà 28/12/2026, đọc bản chép lại, chưa đọc Công báo) | Giá tính thuế không gồm giá trị thưởng của chương trình khách hàng thường xuyên; giảm giá thì tính trên giá đã giảm. Làm KHÔNG đúng luật khuyến mại thì tính như hàng biếu, tặng | Trừ điểm trước thuế, với điều kiện chương trình theo đúng các dòng trên |
| Luật 27/2026/QH16 sửa Luật Thương mại Điều 94 khoản 4 (01/7/2027; do AI rà 28/12/2026, đọc bản tóm tắt) | Bộ trưởng Bộ Công Thương quy định mức giảm tối đa | Chưa đổi gì: mức 50% là dữ liệu có ngày hiệu lực, rà lại khi có thông tư mới |
| NĐ 81/2018 Điều 5; Luật Thương mại Điều 100 | Rượu, thuốc lá, sữa thay thế sữa mẹ, thuốc, hàng cấm: không được khuyến mại, không được dùng để khuyến mại | Không tích điểm, không trả bằng điểm; không biết hàng thuộc nhóm nào thì coi như bị cấm (đơn cũ, hàng đã xoá). Danh sách là dữ liệu (`loyalty/law/vn.json`), giống của `promotions` và có test so hai bên |
| TT 39/2025/TT-BCT Điều 4 khoản 1 (01/7/2025) | Mức giảm tối đa 50% giá ngay trước khuyến mại | **Điểm tính CHUNG** với mọi khoản giảm trên cùng một món (suy luận, chọn phía chặt: người mua trả bằng điểm thì giá họ trả giảm thật). Không dùng mức 100% của đợt khuyến mại tập trung cho phần điểm. **Giá riêng của hạng** (`price_list_id`) cũng là quyền lợi của chương trình, nên giá trước khuyến mại là giá mọi người đang trả: `orders`, `promotions` đo hạn mức từ đó, kể cả khi đang có đợt giảm chung rẻ hơn giá hạng. Chỉ đúng với giá niêm yết đã gồm thuế, tức mọi giá VND. Giá sỉ của NHÓM khách thì là giá bán thường, không phải khuyến mại |
| TT 39/2025 Điều 3 khoản 1, 2 | Hạn mức 50% trên MỘT đơn vị hàng miễn cho Điều 14; hạn mức 50% trên TỔNG giá trị hàng thì không miễn | Quy tắc mà hạng tích nhanh nhất trả lại quá 50% thì bị từ chối; báo cáo cho thấy tỉ lệ thật |
| NĐ 81/2018 Điều 18 khoản 3, Điều 22 | Sửa, dừng chương trình không được làm mất quyền lợi người đã tham gia | Quy tắc đang chạy không sửa được; bộ mới lấy bớt điều đã hứa thì bị từ chối, trừ khi người soạn ghi lý do luật cho phép; điểm giữ giá trị và hạn; hạng giữ tới hạn, trong thời gian chương trình đã công bố. Module không tự gửi thông báo sửa đổi cho cơ quan nhà nước |
| Công văn 6342/TCT-CS (30/12/2024), 3612/TCT-CC (2016), đọc bản tóm tắt | Tiền trừ bằng điểm trong chương trình khuyến mại đúng luật là chiết khấu thương mại, giảm giá tính thuế GTGT | Trừ trước thuế. Hoá đơn ghi khoản trừ là việc của `finance` |
| Luật 91/2025/QH15 Điều 9, 11, 19 khoản 1 điểm d | Xử lý để thực hiện thoả thuận với chủ thể | Theo dõi chi tiêu, xếp hạng để làm đúng điều họ đã tham gia (suy luận). Không tham gia thì không ghi gì. Rời là dừng. Không dùng điểm, hạng để nhắn quảng cáo: việc đó cần đồng ý riêng |

### Trùng khách

- Email và số điện thoại đưa về một dạng (`modules_common::contact`) rồi mới so. Chống trùng trong cả khách thuê, không theo chi nhánh: người mua là một người dù ghé chi nhánh nào.
- **Nhân viên** thêm hay sửa trùng thì 409. Vì vậy nhân viên một chi nhánh biết được "email này đã có" dù hồ sơ ở chi nhánh khác; câu lỗi không nói là ai, ở đâu. Đổi lấy: không có hai hồ sơ cho một người mà không ai hay.
- **Người mua** tự gõ email đã có hồ sơ khác giữ thì vẫn lưu, KHÔNG báo gì (báo là cho người lạ dò ai là khách của cửa hàng), và hồ sơ bị đánh dấu nghi trùng để nhân viên xem.
- **Email, số tự gõ không chặn được nhân viên:** nhân viên (hay file nhập) ghi cùng số đó cho người khác thì hồ sơ của nhân viên giữ, hồ sơ tự gõ thành nghi trùng. Không vậy thì người lạ gõ trước số của Ada là cửa hàng không thêm được Ada, tìm ra hồ sơ của người lạ rồi ghi địa chỉ nhà
  Ada vào đó. Đổi lấy: người mua thật tự đăng ký trước rồi nhân viên thêm lại thì có hai hồ sơ, chờ gộp. **Còn lại phần của người dùng:** hồ sơ có `user_id` thì chủ tài khoản đọc được mọi địa chỉ nhân viên thêm vào; trang quản trị phải hiện rõ điều đó.
- **Không tự nối** tài khoản với hồ sơ có sẵn cùng email: email ở đây do người ta tự gõ, nối theo nó là đưa địa chỉ nhà của người khác cho ai biết email của họ.
- **Gộp** do người có `customers.merge` làm, không gỡ lại được: đòi đúng phiên bản của cả hai hồ sơ; hai hồ sơ đều có tài khoản thì từ chối; một bên có tài khoản, hay từng có và còn email, số chưa ai kiểm, thì phải nói rõ đã kiểm đúng người (`account_verified`). Đúng người KHÔNG có nghĩa là email, số ở hồ sơ là của họ: sau khi gộp, email hay số nào chưa bên nào có nhân viên ghi hay kiểm thì vẫn là chưa kiểm. Một trong hai đang bị chặn thì hồ sơ còn lại bị chặn.
  Hai hồ sơ đều có tài khoản mà một tài khoản không còn dùng ở đây (ở lại khách cũ sau khi tách, người đó lập tài khoản mới, hai khách thuê sắp gộp) thì **gỡ tài khoản** trước: `DELETE /customers/{id}/account`, quyền riêng `customers.accounts.detach`, AI agent chờ duyệt. Module không biết tài khoản nào còn ở khách thuê này (`docs/CORE-REQUESTS.md`), nên người gỡ phải tự kiểm.
  Hồ sơ còn nguyên; chủ tài khoản đó không thấy nó nữa.
  Hai hồ sơ khác nhóm thì đòi thêm `customers.groups.manage`, dù gộp chiều nào: gộp là đổi giá của một trong hai.
  Ghi chú, địa chỉ, nhãn dồn về hồ sơ còn lại; nhóm hay nhãn không gắn được ở đó (đơn vị khác), hay quá mức tối đa, thì từ chối chứ không bỏ bớt. Ai giữ ID cũ thì nghe event `customers.customer_merged`, hay cứ hỏi ID cũ.

- **Xoá một hồ sơ còn gì ở chương trình khách hàng thường xuyên** (điểm, nợ điểm, hạng, chi tiêu đang tính để xét hạng, đơn chưa xong) thì bị từ chối (`customers.loyalty_would_be_lost`) trừ khi gửi `lose_loyalty: true`: hồ sơ thứ hai của một người thì gộp, không xoá. Xoá theo yêu cầu của người có dữ liệu (`privacy`) thì không hỏi.

### Quyền

`customers.read`, `.write`, `.export`, `.merge`, `.accounts.detach` (gỡ tài khoản khỏi hồ sơ), `.delete`, `.groups.manage`, `.notes.read`, `.notes.write`, `.points.redeem` (tiêu điểm hộ), `.loyalty.adjust` (sửa điểm, đặt hạng, cho rời chương trình), đều theo nút; `.loyalty.manage` (quy tắc, báo cáo) xét ở nút gốc. Tách như vậy vì: xem từng người khác với mang cả danh sách ra ngoài; nhóm quyết giá; ghi chú có thể nói điều tế nhị; xoá và gộp không gỡ lại được.
Mỗi lần đọc hồ sơ, địa chỉ, ghi chú, xuất file ghi vào nhật ký đọc dữ liệu nhạy cảm của core. Lệnh sửa và gộp trả cả hồ sơ nên đòi cả `customers.read` và cũng ghi nhật ký.

### Phần của người mua (`/customers/me`)

- Chỉ phiên đăng nhập của chính họ: API key, ứng dụng, AI, nhân viên hỗ trợ vào hộ bị từ chối. Tìm hồ sơ chỉ bằng ID tài khoản của phiên, không nhận ID khách từ ngoài.
- Điểm, hạng (`/me/membership`, `/me/points`): tự tham gia, tự rời, xem sổ; không thấy lý do, ghi chú nhân viên viết khi điều chỉnh.
- Không trả nhóm, nhãn, trạng thái, ghi chú, dấu nghi trùng. Không có tool MCP: đường này không dành cho AI.
- Khách bị chặn vẫn xem, sửa được hồ sơ của mình (quyền của người có dữ liệu); `orders` mới là chỗ từ chối bán.

### Sáu thứ, và vì sao

- **AI: chỉ quét chữ của chương trình** (tên, thể lệ, tên và quyền lợi của hạng), vì mọi người mua đọc. Hồ sơ, địa chỉ, ghi chú là dữ liệu cá nhân nên không gửi cho nhà cung cấp AI, và không ra trang nào cho người khác đọc. Tên nhóm, nhãn chỉ nhân viên thấy. Vẫn khai đủ từng trường kèm lý do ở `moderation.rs`.
- **Tìm kiếm chung** chỉ trả lời khi gõ TRỌN một email hay một số điện thoại, và ghi nhật ký đọc. Ô chung hỏi mọi module mỗi lần gõ: tìm theo tên thì gõ tên để tìm bài viết cũng thành đọc dữ liệu của người mang tên đó. Tìm theo tên: `POST /customers/search`, chữ tìm nằm trong
  thân request để không vào nhật ký truy cập.
- **Số liệu:** hồ sơ nghi trùng; khách mới trong 7 ngày (màn `customers.customers`); hội viên (màn `customers.members`).
- **Thông báo:** `customers.duplicates_waiting`, mỗi sáng một tin cho người gộp được khi có hồ sơ MỚI nghi trùng; không nêu tên. Trang quản trị phải có trang `/customers?duplicates=true`. Cho chính người mua có tài khoản, chỉ trong ứng dụng: `customers.tier_up`, `customers.tier_given`, `customers.tier_down`, `customers.points_expiring` (30 ngày trước, mỗi ngày hết hạn một tin); website phải có trang `/account/membership`. Không báo nhân viên việc gì của chương trình: không có gì chờ người xử lý.
- **Xuất CSV** dựng ngay trong request, tối đa 20.000 dòng hay 8 MiB, quá thì báo để chia nhỏ. Không qua khung xuất của core vì khung giữ file trên máy chủ (thêm một chỗ phải xoá khi khách đòi xoá) và chưa nhận bộ lọc. Không có địa chỉ, ghi chú trong file. Nhóm, nhãn của đơn vị ngoài phạm vi người xuất thì ghi ID. Hội viên (`customers.members`) và sổ điểm (`customers.points`) thì qua khung của core, có bộ lọc: file chỉ có ID khách nên không vướng điều trên.
- **Nhập CSV** tối đa 5.000 dòng, chạy thử, lỗi theo dòng, chỉ THÊM: ai đã có thì bỏ qua và đếm. Bắt buộc nói dữ liệu lấy từ đâu, lưu cùng từng hồ sơ. Cột nhóm, trạng thái của file xuất bị từ chối chứ không lờ đi.
- **Nhập số dư điểm mang sang** (`POST /customers/points/import`): CSV hai cột, tối đa 2.000 dòng, chạy thử, có dòng sai thì chưa cộng cho ai, gửi lại cùng tên file không cộng hai lần.
  Mọi điều biết trước được kiểm TRƯỚC khi ghi; ghi thì theo lô 50 người một transaction, vì khoá hai nghìn khách trong một transaction là chặn họ mua hàng suốt lúc đó. Người chưa đủ tuổi theo ngày sinh ở hồ sơ thì cả file bị từ chối, nêu dòng của họ. Khách vừa bị xoá hay đổi giữa lúc kiểm và lúc ghi thì chỉ người đó không được cộng, và câu trả lời nêu dòng của họ (`missed`). Hồ sơ của hai dòng trong file đã gộp làm một, giữa hai lô hay trước khi gửi lại file, mà mới có dòng của hồ sơ đã mất được cộng, thì dòng còn lại cũng vậy (`customers.balance_unclear`): không đoán hai dòng là hai số dư hay một số dư ghi hai lần, người nhập xem sổ rồi cộng tay phần thiếu. Dòng sổ của file đi theo lần gộp mang tên hồ sơ cũ trong khoá (`from:…`), nên người đã có dòng của mình thì không bị báo. Báo không có nghĩa là chưa cộng: hồ sơ đã nhận điểm gộp vào người có tên ngoài file rồi gửi lại đúng file đó thì cũng báo, dù điểm đã đủ, nên câu báo bảo xem sổ trước. Giới hạn: file nêu người bằng email, số thì gửi lại phải nhìn hồ sơ đang giữ email đó; A đã nhận, B chưa, gộp B vào A và lấy email của B, rồi gửi lại riêng dòng của B với CÙNG số điểm thì câu trả lời là "đã có". Gộp hồ sơ giữa chừng một đợt chuyển điểm thì nêu người bằng ID. Khi đó dòng của hồ sơ đã gộp mất bị báo `not_found` và cả file chưa được ghi: bỏ dòng đó rồi gửi lại. Khách nêu bằng ID, email hay số điện thoại; email, số do chủ tài khoản TỰ GÕ mà chưa ai kiểm thì bị từ chối (`not_checked`): ai cũng gõ được số của người khác. Nhập danh sách khách trước thì hồ sơ của nhân viên giữ các số đó.
- **MCP:** mọi việc quản trị, trừ nhập / xuất file (cả danh sách khách không đi qua hội thoại AI). Sửa điểm, đặt hạng, cho rời chương trình, soạn quy tắc: lệnh của AI agent chờ người duyệt; nhập số dư thì agent bị từ chối.

### Dữ liệu cá nhân

- **Theo tài khoản:** xuất hồ sơ và sổ địa chỉ; phần nội bộ (trạng thái, nhóm, nhãn, ghi chú) và ghi chú của lệnh điều chỉnh điểm chỉ được nêu tên (`left_out`, luôn đủ năm, kể cả khi không có gì); nhân viên xử lý yêu cầu mới thấy, và quyết đưa gì cho người hỏi. Xoá tài khoản thì xoá trọn hồ sơ, bỏ tên người đó khỏi ghi chú họ từng viết.
- **Theo email / số điện thoại:** email, số do nhân viên ghi hay đã kiểm thì hồ sơ LÀ người đó, xuất và xoá trọn, kể cả khi hồ sơ đang gắn tài khoản. Email, số chỉ là chữ chủ tài khoản tự gõ, dù tài khoản còn hay đã gỡ, thì có thể là của người khác: xuất chỉ nói hồ sơ nào ghi địa chỉ đó, xoá chỉ gỡ đúng email hay số đó. Nhân viên đã kiểm (gọi lại số đó, gửi thư tới email đó) thì sửa hồ sơ với `checked: ["email"]`; từ đó hồ sơ là của người giữ địa chỉ ấy, và không ai khác giữ được nó. Hồ sơ trả về `unchecked` để giao diện hiện chỗ chưa kiểm. Xác nhận phải gửi kèm phiên bản hồ sơ đã đọc (người mua có thể vừa đổi email). Gửi lại đúng email cũ như mọi form vẫn làm thì KHÔNG phải là đã kiểm. Chỉ NGƯỜI xác nhận được: AI agent, tài khoản dịch vụ, app thì không, và email, số chúng sửa ở hồ sơ của người từng tự nhập (có hay từng có tài khoản, kể cả qua một hồ sơ đã gộp vào: `had_account`) thì chờ người kiểm. Người đăng nhập mà gọi qua MCP cũng tính là AI agent. Email, số máy ghi vào hồ sơ KHÁC vẫn dùng như nhân viên ghi, nhưng hồ sơ nhớ điều đó (`email_by_machine`, `phone_by_machine`): gộp hồ sơ ấy với hồ sơ có hay từng có tài khoản thì giá trị đó là chưa kiểm. Không vậy thì máy chép email người mua tự gõ sang hồ sơ mới, gộp lại là thành đã kiểm mà chưa người nào nhìn. Dữ liệu có trước bản này không biết ai ghi nên coi như người ghi. Địa chỉ nhận hàng mang số đó trong sổ của người khác cũng được xuất và xoá.
- **Theo ID hồ sơ** (`contact`): trọn hồ sơ, theo được ID đã gộp.
- **Sau khi tách, hồ sơ ở bên mới còn ghi một tài khoản mà bên đó không có:** email chưa ai kiểm thì xoá theo email chỉ gỡ email, tên, địa chỉ và điểm còn nguyên, vì module không biết tài khoản đó đã mất (`docs/CORE-REQUESTS.md`). Người xử lý yêu cầu làm theo thứ tự: xuất theo email, lấy `customer_id` trong `named_in_accounts`, kiểm đúng người, rồi xoá theo ID hồ sơ đó. Gỡ tài khoản rồi xoá theo email thì chỉ xoá trọn khi email đó do nhân viên ghi hay đã kiểm: không thì người có email thật sẽ đọc và xoá được hồ sơ của người từng gõ nhầm (hay cố ý gõ) email của họ.
- **Điểm, hạng** đi cùng hồ sơ: xuất đủ sổ điểm, đơn đã tính, lịch sử hạng; xoá hồ sơ là xoá hết, kể cả nợ. Không giữ lại gì: chứng từ mua hàng ở `orders`. Tài khoản nhân viên bị xoá thì các dòng họ từng ghi mất tên họ, con số ở lại.
- **Giữ tới khi bị xoá.** Tự xoá khách lâu không mua cần biết lần mua cuối, là việc của `orders`.
- **Module bị tắt** vẫn xuất, xoá được.
- **Giới hạn:** chữ trong ghi chú và tên người nhận hàng không dò theo email / số; người xử lý yêu cầu tự tìm.

### Căn cứ pháp lý (do AI rà 26/12/2026)

Không phải ý kiến pháp lý. Đọc bản Công báo; "suy luận": luật không viết nguyên câu. Chưa thấy văn bản sửa đổi nào khác tới ngày rà.

| Văn bản, điều (hiệu lực) | Nội dung | Module làm |
| --- | --- | --- |
| Luật 91/2025/QH15 Điều 3 (01/01/2026) | Chỉ thu đúng phạm vi, mục đích cụ thể; giữ trong thời gian phù hợp | Bắt buộc mỗi tên; ngày sinh, giới tính tắt sẵn (`customers.collect_birth_date`, `customers.collect_gender`) |
| Luật 91/2025/QH15 Điều 9, 11, 19 khoản 1 điểm d | Xử lý để thực hiện thoả thuận với chủ thể thì không cần đồng ý; mục đích khác thì cần | Tên, liên hệ, địa chỉ để bán và giao hàng (suy luận). Ngày sinh, giới tính: cửa hàng thông báo và xin đồng ý trước khi bật. Quảng cáo: đồng ý riêng ở `engage` / `privacy` |
| Luật 91/2025/QH15 Điều 4, 10, 13, 14; NĐ 356/2025/NĐ-CP Điều 5 (01/01/2026) | Quyền xem, sửa, xoá, nhận bản sao; trả lời tiếp nhận trong 02 ngày làm việc, thực hiện trong hạn của từng loại yêu cầu | `/customers/me` cho người có tài khoản; `privacy` của core cho mọi người, hạn do core theo dõi |
| NĐ 356/2025/NĐ-CP Điều 3, 4 | Tên, ngày sinh, giới tính, địa chỉ liên hệ, số điện thoại là dữ liệu cơ bản. Dữ liệu theo dõi hành vi trên mạng là nhạy cảm | Khai `Basic`. Module giữ số tiền mua của hội viên, không giữ hành vi trên mạng; tự phân khúc sau này phải xét lại |
| NĐ 356/2025/NĐ-CP Điều 6 khoản 3 | Thiết lập mặc định phải bảo vệ dữ liệu | Trường tuỳ chọn tắt sẵn; ghi chú, xuất file cần quyền riêng |
| Luật 91/2025/QH15 Điều 24; Luật Trẻ em 102/2016/QH13 Điều 1 (01/6/2017); NĐ 330/2026/NĐ-CP Điều 60 (19/8/2026) | Trẻ em (dưới 16 tuổi): cần người đại diện đồng ý; vi phạm phạt 30–50 triệu đồng | Từ chối ngày sinh dưới 16 tuổi, vì chưa có chỗ ghi lời đồng ý của người đại diện. Tham gia chương trình khách hàng thường xuyên thì luôn hỏi tuổi; hồ sơ thường mà không thu ngày sinh thì không biết tuổi: cửa hàng tự lo |
| NĐ 392/2026/NĐ-CP (15/11/2026) sửa NĐ 356 | Không chạm Điều 5, 6 | Không đổi gì |
| Luật TMĐT (văn bản hợp nhất 187/2026/VBHN-LQ-VPQH) | Dữ liệu giao kết hợp đồng giữ ít nhất 03 năm | Việc của `orders`: đơn hàng chép tên, địa chỉ của riêng nó, nên xoá khách ở đây không xoá chứng từ |

### Việc sau phải nhớ

- `orders` giữ ID khách, chép tên / địa chỉ vào đơn, từ chối khách `blocked`, lấy giá theo nhóm. Khách vãng lai đặt hàng không tạo hồ sơ: lý do ở mục Module `orders`.
- Tự phân khúc (đoán sở thích, khả năng chi trả, nguy cơ bỏ đi) là đánh giá con người bằng máy: xét căn cứ pháp lý riêng trước khi làm. Hạng hội viên không thuộc loại đó: lý do ở mục "Chương trình khách hàng thường xuyên".

## Module `moderation`

Bộ quét nội dung: từ khoá (luôn chạy) và AI bằng khoá của cửa hàng (tắt sẵn), chung một danh sách "cần xem lại". Do AI làm 24/12/2026 trong phạm vi chủ dự án đã duyệt (mục Lộ trình).

### Ranh giới, ai phụ thuộc ai

- Hợp đồng nằm ở core (`autoxide_kernel::unstable::content`, hướng dẫn `docs/guides/content-scanning.md` của core), thay trait `Source` trước đây của repo này (26/12/2026). Module khai trường và loại bản ghi trong manifest, đóng góp một `ContentSource`;
  `moderation` đọc mọi module qua `Contents`. Không module nào phụ thuộc `moderation`, và nó đăng ký ở đâu trong server cũng được. Không cài nó thì phần khai không ai đọc và các module chạy như cũ.
- Core giữ các luật chung, nên `moderation` không tự kiểm nữa: trường không khai thì nạp ra là lỗi, tên trường kiểu mật khẩu hay giấy tờ thì server không khởi động, chỉ thứ công khai được ra ngoài (`Contents::outside`), ai được xem bản ghi nào (`Contents::may_read`).
- **Không quét loại có chủ hay có dữ liệu cá nhân** (AI quyết, 26/12/2026): core cũng khai phần của nó, trong đó tên file người ta tải lên là dữ liệu cá nhân có chủ. Quét thì phải ghi chủ của từng mục, xoá theo khi tài khoản bị xoá, và giữ đúng phần che
  tên; đổi lại chỉ báo được tên file, mà ảnh thì đã được xem cùng bản ghi gắn nó. Tên đơn vị, nhóm của core thì quét từ khoá như mọi chữ khác. Quét loại có chủ là một quyết định riêng.
- Không gọi `Contents::conclude`: module gốc chưa module nào làm gì với kết luận, gọi chỉ tốn thêm một lần nạp. Có module cần thì gọi sau khi ghi mục.
- CHỈ cảnh báo: không đường nào từ `moderation` ghi được vào module khác.

### Cách khai một trường

Trong `modules/<module>/src/moderation.rs`:

- `FIELDS`: từng trường đầu vào, gọi tên như OpenAPI (`ProductTextRequest.name`): `ContentField::outside` (quét từ khoá, và AI khi cửa hàng bật), `ContentField::here` (chỉ từ khoá, không bao giờ ra khỏi máy chủ), `ContentField::personal` (dữ liệu cá nhân: bộ
  quét này không đọc), `ContentField::never` kèm lý do. Lý do và tên loại có bản dịch ở `locales/vi.json`, vì core hiện chúng ở `GET /kernel/modules`.
- `KINDS`: loại bản ghi, quyền đọc, địa chỉ API, event nào làm nó đổi hay mất. **Mọi event làm bản ghi đổi giữa công khai và không** (mở bán, đăng, ẩn, thôi ẩn) phải có trong `changed_by`: thứ chưa công khai không được gửi cho AI, nên thiếu event lúc nó thành
  công khai thì AI không bao giờ xem nó. `doi_cong_khai_thi_bo_quet_duoc_bao` ở `catalog` và `content` kiểm điều này. `topics` để trống là tìm hàng cấm, hạn chế (`moderation::api::GOODS`).
- `ContentRecord::public`, `ContentText::public` là điều website ĐANG hiện, không phải cờ của riêng bản ghi: tính cả ngày hiện, danh mục cha, lệnh ẩn, thuộc tính không hiện. Chưa chắc thì khai là không công khai.
- `load`: nạp chữ (đã bỏ định dạng) và ảnh theo lô; `ids_after`: đi hết dữ liệu đã có. Ảnh phải là file đang GẮN vào bản ghi (`Attachments` của `files`), không thì bộ quét không mở được. Khoá gắn là `<loại>:<id>`; module gắn dưới khoá khác thì dùng
  `ContentRecord::picture_held_by` (`content`: ảnh SEO, ảnh trong bài). `server/tests/moderation.rs` kiểm với `files` thật. Bản nháp và bản đang đăng của `content` cùng được nạp khi chúng khác nhau.
- **Kiểm tự động:** `khai_du_moi_truong_nhap` ở mỗi module và `server/tests/moderation.rs` so phần khai với OpenAPI thật (`TestApp::undeclared_content`), `nap_du_moi_truong_da_khai` kiểm trường nào khai đọc cũng nạp ra được (`TestApp::unloaded_content`). Module MỚI
  chưa khai gì cũng đỏ (test của `server` đọc OpenAPI của chính `axm`).
- Phải khai: chuỗi chữ tự do, ID file, và chỗ OpenAPI không nói bên trong có gì. Không phải khai: số, đúng / sai, ngày, ID bản ghi khác, danh sách giá trị cố định trong OpenAPI, trường
  `writeOnly`. Tham số địa chỉ không được lưu nên không tính.
- **Không khai quét được** (server không khởi động): trường có tên kiểu mật khẩu, OTP, PIN, secret, token, thẻ, CVV, CCCD, CMND, hộ chiếu, danh tính. Trường email, số điện thoại,
  ngày sinh, người nhận thì không khai cho AI được. Kiểm theo TÊN trường: trường đặt tên khác đi thì người viết và người xem lại phải tự thấy.

### So từ khoá

- Theo từ, không theo khúc chữ; không phân biệt hoa thường; chữ gõ không dấu khớp từ có dấu. Từ khoá đặt `match_accents` thì trong đoạn CÓ dấu phải đúng dấu (`súng` không khớp
  "quả sung"), đoạn gõ hoàn toàn không dấu vẫn so không dấu.
- Từ loại trừ: chỗ khớp nằm trong cụm loại trừ thì bỏ. Chỗ khớp nằm trong chỗ khớp dài hơn thì chỉ báo cái dài.
- Không nhận biểu thức chính quy. Trần: 500 từ của cửa hàng, mỗi từ 80 ký tự và 8 tiếng, 20 cụm loại trừ. Chi phí so không theo số từ khoá.
  Mỗi đoạn chữ xét tới 20.000 chỗ, mỗi bản ghi kể tới 500 chỗ khớp; đoạn cố tình lặp quá số đó thì phần sau không được xét (mục đã mở vì phần trước,
  trừ khi phần trước toàn chỗ được loại trừ).
- Không quét địa chỉ (slug): không dấu nên `qua-sung` không phân biệt được với `súng`, mà tên bên cạnh đã được quét.
- **Bộ mặc định** (`pack/vn.json`): chỉ thứ bị cấm hay sắp bị cấm bán theo gói luật của `catalog`, và thuốc kê đơn. Căn cứ từng nhóm ở mục Module `catalog`, "Căn cứ pháp lý"; bộ
  này không khẳng định luật, chỉ gợi ý chỗ cần xem. Hàng được bán có điều kiện (bia, sữa trẻ em, bình bú) KHÔNG có trong bộ: hàng xếp đúng nhóm rồi cũng bị báo thì không ai còn đọc
  danh sách. Cửa hàng tắt từng từ hay cả nhóm; khai lại cùng từ thì bản của cửa hàng thay bản mặc định.

### Mục cần xem lại

- Một bản ghi một mục, mang mọi chỗ khớp của nó. Đóng khi không còn chỗ khớp.
- **Không sao:** nhớ dấu băm từng chỗ khớp, gồm (trường, ngôn ngữ, từ khoá, cả DÒNG chữ). Báo lại khi có chỗ khớp chưa từng xem: dòng đó đổi, thêm dòng khác có từ khoá, hay từ khoá
  mới khớp. Sửa đoạn khác, bỏ vào thùng rác rồi lấy ra, tắt rồi bật từ khoá thì không báo lại (trừ khi có một lượt quét lại trong lúc bản ghi nằm ở thùng rác: lượt đó
  bỏ mọi mục của bản ghi không nạp ra được, để dấu băm không sống lâu hơn bản ghi). Người bấm gửi phiên bản đã đọc mà từ lúc đó có chỗ khớp mới thì bị 412.
- **Không lưu chữ nào của bản ghi:** bảng chỉ có ID, nút, dấu băm. Tên, đoạn trích tính lại từ dữ liệu gốc mỗi lần đọc, nên gốc bị xoá hay người xem hết quyền là mất ngay, và bản sao
  lưu, nhật ký, event không có gì để lộ. Giá phải trả: đọc danh sách phải nạp bản ghi (theo lô), và một trang có thể ít mục hơn `limit`.
- **Quyền:** `moderation.read` VÀ quyền đọc của loại bản ghi (`ContentKind::read`), cùng ở nút của nó; kiểm lại trên nút hiện tại của bản ghi, vì nó có thể vừa chuyển nút. Từ khoá, quét lại
  toàn bộ: `moderation.manage` ở nút gốc.
- ID của mục suy ra từ (loại, bản ghi), không sinh ngẫu nhiên: danh mục dùng chung được chép khi tách khách giữ nguyên ID, nên hai bên cùng mở mục cho nó; khác ID thì lượt
  gộp lại bị chặn vì trùng. Dấu băm là SHA-256 không khoá (khoá theo khách thì tách khách là mất mọi quyết định): ai đọc được database có thể thử đoán một dòng ngắn.
- **Số trên trang tổng quan** (`moderation.open_items`) dùng chung điều kiện với danh sách (`items::listed`), nên bằng `total` của nó. Như `total`, nó đếm theo nút ghi trên mục: bản ghi vừa bị xoá hay chuyển nút thì lệch cho tới khi event được xử lý
  (thường vài giây). Đếm chính xác thì phải nạp mọi bản ghi.
- **Xuất từ khoá** qua khung xuất của core (exporter `moderation.keywords`, `POST /kernel/exports`), thay `GET /moderation/keywords/export` và tool `export_keywords`: từ khoá không phải dữ liệu cá nhân nên file nằm 7 ngày không sao, và core lo việc
  chỉ người yêu cầu tải được, nhật ký, hạn xoá. Tên cột giữ nguyên nên file nhập lại được bằng `POST /moderation/keywords/import`. Từ khoá là của cả khách: người chỉ có `moderation.read` ở một nhánh thì lượt xuất báo `failed`.
- **Gộp khách: cài đặt của khách nhận thắng** (do AI chọn 28/12/2026). Từ khoá, nhóm từ đã tắt là quyết định của cả một khách: cộng hai bên lại thì một nhóm bên kia tắt sẽ tắt luôn ở khách nhận, và hai bên cùng có một từ thì lượt gộp bị chặn. Tách thì khách mới có bản chép, như trước. Người vận hành: "GỘP: sau" mục 7.
- **File từ khoá** chỉ sửa từ đã có thì nhận được cả khi khách đã đủ trần 500 từ: trần chỉ tính từ MỚI.
- Module không giữ dữ liệu cá nhân: ai đã đánh dấu thì có trong nhật ký (event `moderation.item_reviewed`), không có trong bảng.

### Khi nào quét

- Sau khi lưu, qua event có sẵn của module gốc, trong lúc phát event. Không thêm việc nào vào transaction lưu. Bản ghi không khớp gì (đa số) thì chỉ đọc, không ghi.
- Không giữ khoá trong lúc quét: bên nào ghi thì ghi xong đọc lại bản ghi và số phiên bản từ khoá, khác thì làm lại.
- Quét lại tất cả tự chạy khi: khách có việc đầu tiên sau khi cài module (dữ liệu có sẵn), chương trình có bộ mặc định mới, từ khoá đổi (chờ 30 giây để gộp), dữ liệu vừa sang từ khách
  khác. Người có `moderation.manage` bấm được bất cứ lúc nào. Lô 100, ghi chỗ dở sau mỗi lô. API không trả
  số bản ghi đã quét: đó là tổng số của cả khách, kể cả nhánh mà người hỏi không đọc được; số này nằm trong nhật ký máy chủ.
- Module bị tắt rồi bật lại, hay gói của khách tạm không có nó: core xếp job `moderation.reconcile`, quét lại toàn bộ dữ liệu của khách đó.
- **Mỗi ngày một lượt cho mỗi khách** (`moderation.daily_rescan`, 26/12/2026): có thay đổi không event nào nói tới đúng bản ghi, như banner, bộ sưu tập, nhãn menu tới ngày hiện, danh mục cha hiện lại, gói của khách có lại một module, chương trình mới khai
  trường khác đi. Bản ghi không đổi thì chỉ đọc, không ghi và không gọi AI. Chạy từ 01:30 tới 04:30 giờ Việt Nam, mỗi khách một giờ cố định; đêm mà máy chủ không chạy thì bù lúc chạy lại, rải trong 3 giờ từ lúc đó. Vì vậy AI có thể xem các thứ đó chậm tới một ngày,
  và thứ chỉ hiện chưa đầy một ngày (bộ sưu tập giờ vàng) thì có thể không bao giờ được AI xem; từ khoá vẫn quét nó ngay lúc lưu. Lượt đứng yên quá 3 giờ coi như mất job, lần sau lập lượt mới.

### Thông báo

- Qua `notifications` của core, "nếu có", loại `moderation.items_waiting`, người nhận tắt được. Gộp: chờ 10 phút sau mục đầu, rồi tối đa một tin mỗi người mỗi 24 giờ, bao nhiêu nút cũng vậy (`HoldersAcross`). Mục mở ra trong đúng
  một phút trước giờ gửi có thể được nhắc lại ở lượt sau: thà thừa một lần còn hơn sót.
- **Tách, gộp lúc tin đang hẹn:** khách nhận dữ liệu tự hẹn lại nếu còn mục chưa báo; gộp thì lấy mốc "đã báo tới đâu" CŨ hơn của hai bên. Vì vậy sau một lần tách hay gộp có thể có một tin nhắc lại: thà thừa còn hơn sót.
- `moderation.ai_stopped` (AI phải ngừng): một tin cho người giữ `moderation.ai` ở nút gốc, mỗi lần ngừng một lần.
- Người nhận của `items_waiting`: ai giữ `moderation.read` với tới một nút có mục mới. Không nêu tên hàng, không nêu số lượng: quyền xem từng thứ chỉ kiểm được khi mở danh sách. Người
  giữ `moderation.read` mà không đọc được loại dữ liệu đó có thể nhận tin rồi thấy danh sách trống.

### Quét bằng AI

Chủ dự án chốt 24/12/2026: mỗi cửa hàng tự gắn khoá, trả tiền thẳng cho nhà cung cấp; tắt mặc định; bật là dùng được ngay, cả với dữ liệu đã có; chỉ cảnh báo; AI hỏng thì
việc nhập và bán không bị ảnh hưởng. Phần dưới do AI chọn.

- **Nhà cung cấp** (`ai/provider.rs`): OpenAI, Google Gemini, FPT AI Marketplace. Ba nơi nhận cùng một dạng yêu cầu ("chat completions") nên chỉ có một bộ nối; đều nhận ảnh và trả
  JSON theo khuôn. Anthropic có cổng cùng dạng nhưng tài liệu của họ ghi là để thử, không phải để chạy lâu dài: thêm sau bằng bộ nối riêng. Đã đọc tài liệu của từng nơi 24/12/2026.
- **Không cho nhập địa chỉ máy chủ AI:** địa chỉ nằm trong chương trình, nên không ai bắt máy chủ gọi vào mạng nội bộ được. Chỉ HTTPS, không theo chuyển hướng, mỗi lượt 30 giây, câu trả
  lời tối đa 256 KB. Tên model là chữ cửa hàng nhập, không có danh sách trong code.
- **Khoá:** mã hoá bằng `Sealer`, gắn với khách và dòng của nó; chỉ đi vào, chỉ mở ngay trước lúc gọi. API chỉ nói có khoá hay chưa, và bốn ký tự cuối cho người có `moderation.ai`. Câu
  báo lỗi của nhà cung cấp chỉ đọc để xếp loại rồi bỏ, vì nó có thể nhắc lại khoá. Đổi nhà cung cấp thì phải nhập khoá mới.
- **Quyền `moderation.ai`**, chỉ ở nút gốc, tách khỏi `moderation.manage`: người này tiêu tiền và quyết định gửi dữ liệu ra ngoài. Đặt và bật chỉ NGƯỜI làm được, chỉ qua REST: khoá đi qua một cuộc trò
  chuyện với AI là đã lộ. MCP xem, thử, tắt được.
- **Gửi gì:** chỉ trường khai `ContentField::outside`, của bản ghi đang CÔNG KHAI (`ContentRecord::public`): hàng nháp, bài chưa đăng, phần sửa
  chưa đăng của bài đang đăng (`ContentText::public`), hàng hay danh mục đang có lệnh ẩn không ra khỏi máy chủ. "Công khai" là điều website đang hiện: tính cả
  danh mục cha, ngày hiện, luật cấm trưng bày (danh mục chung mà một nhánh xếp vào nhóm cấm thì cả bản ghi không gửi), thuộc tính không hiện hay chưa hàng đang bán nào mang, menu của nhánh theo website của nhánh, biến thể đang tắt, chuyên mục chưa có bài, đích của mục menu, ngôn ngữ đang bật và
  file ảnh đã công khai hay chưa. Thứ thành công khai mà không có lần lưu nào của chính nó (tới ngày, đích vừa đăng) được xem ở lần lưu hay lượt quét hằng ngày sau đó. Che email và dãy từ 9 chữ số, viết liền hay cách bằng dấu thường dùng trong một số; và số điện thoại Việt Nam bị cắt bằng dấu bất kỳ (gạch dài, hai chấm, hình trang trí), viết bằng chữ số toàn chiều rộng hay đóng khung. Số cách bằng gạch dài, dấu nhân, vạch đứng mà không có dạng số điện thoại thì để nguyên: khoảng giá, khoảng ngày, kích thước cũng viết như vậy (viết bằng dấu cách, phẩy, gạch ngắn mà đủ 9 chữ số thì vẫn bị che), che đi thì AI không còn biết món hàng là gì. Chỉ GIẢM rủi ro,
  tên người, địa chỉ, ảnh có người trong chữ và ảnh công khai vẫn đi; không được coi là đã hết dữ liệu cá nhân. Tối đa 24.000 ký tự, 400
  dòng, 3 ảnh đầu, mỗi ảnh 4 MB (PNG, JPEG, WebP, GIF); phần quá trần AI không xem. Không gửi ID, giá, tên cửa hàng.
- **Gợi ý lúc nhập** (`POST /catalog/products/group-suggestions`, tool `catalog.suggest_product_groups`; quyền sửa hàng): đặt ở `catalog` vì quyền là của `catalog`; phần tìm ở
  `moderation`, qua `ContentChecker` của core mà `catalog` hỏi "nếu có". Từ khoá luôn trả lời; AI thêm vào khi cửa hàng bật phần chữ, hạn 8 giây, 10 lần mỗi phút mỗi người, tính vào trần của ngày. AI tắt, chậm,
  hỏng, hết lượt thì câu trả lời nói rõ (`ai`), không phải lỗi. `clean` chỉ `true` khi không thấy gì VÀ mọi chữ đã được xem tới hết bằng mọi cách cửa hàng bật: chữ quá trần gửi AI, AI không trả lời thì `false`. Giao diện không được coi danh sách trống là sạch. Không lưu gì. Đây là chỗ duy nhất chữ CHƯA công khai được gửi, và chỉ khi có người bấm.
- **Khi nào:** sau khi lưu 30 giây, bằng job riêng; chỉ phần chữ hay phần ảnh nào đổi so với lần AI xem trước (so dấu băm). Bật lên thì lượt quét lại xếp mọi dữ liệu đã có vào hàng chờ. Mỗi
  lượt gọi một bản ghi: chữ của món này không đổi được kết quả của món khác. Đổi model thì không tự hỏi lại thứ đã xem.
- **Trần mỗi ngày** do cửa hàng đặt, mặc định 500 lượt, tối đa 20.000, ngày theo giờ Việt Nam; tính cả lượt thử và lượt hỏng. Hết thì chạy tiếp hôm sau, việc mới lưu trước việc cũ.
- **Lỗi:** khoá sai, hết tiền, sai model, bị từ chối: ngừng ngay, báo người có `moderation.ai` một lần (`moderation.ai_stopped`), không tự thử lại; sửa cài đặt hay bấm thử thành công thì chạy tiếp. Bận: cả
  khách chờ, lâu gấp đôi mỗi lần, nhiều nhất một giờ. Một bản ghi cứ làm hỏng câu trả lời: ba lần thì thôi cho tới khi nó đổi; mười lần hỏng liền nhau thì ngừng hẳn; đổi khoá hay model
  thì các bản ghi đã thôi thử được thử lại.
- **Câu lệnh lừa trong chữ của cửa hàng:** AI chỉ được trả mã dòng và mã nhóm trong danh sách vừa gửi, mã lạ thì bỏ, và nó không có công cụ nào. Lý do của AI chỉ xin ở gợi ý lúc nhập, cắt còn một dòng 200 ký tự, có dấu hiệu thẻ HTML hay link thì bỏ, trả thẳng cho người đang gõ, không lưu. Vì vậy câu
  lệnh lừa nhiều nhất là che được chính món chứa nó; từ khoá vẫn quét món đó.
- **Kết quả** lưu dạng (mã nhóm, dấu băm của đúng dòng hay ảnh đó), không có chữ. Hiện ở `ai_matches` của mục, cạnh `matches` của từ khoá. Dòng đổi thì kết luận cũ hết hiệu lực ngay, mục đóng nếu không còn
  gì. "Không sao", quyền xem, tắt nhóm: cùng luật với từ khoá. Dòng mà từ khoá cùng nhóm đã báo thì không báo lần nữa.
- **Tắt** thì ngừng gửi ngay, số đang chờ (`waiting`) về 0 (lượt đang chuẩn bị cũng bỏ; lượt đã gửi đi rồi thì không rút lại được), giữ khoá và kết quả; bật lại phải xác nhận lưu ý lần nữa. **Xoá** (`DELETE /moderation/ai`) bỏ cả khoá lẫn kết quả, trở lại như chưa từng bật.
- **Tách, gộp khách:** khoá và cài đặt không bao giờ sang khách khác, kể cả khi gộp vào một khách chưa đặt gì: bên đó chưa ai đồng ý gửi dữ liệu đi. Kết quả đi theo bản ghi.
- **Giới hạn:** AI nhầm cả hai chiều. Ảnh hỏi lại theo bản mới nhất ngay trước lúc gửi (`Files::public_now`, 27/12/2026): vừa có ảnh nào thôi công khai thì lượt đó không gửi gì, lượt sau xem lại. Còn lại đúng khoảng giữa câu hỏi và lúc gửi. Ảnh đi cùng bản ghi bị ẩn hay thu hồi thì không: `files` từ chối mở theo bản mới nhất. Ảnh chưa quét virus xong hay chưa công khai thì chưa gửi, xem ở lần lưu hay lượt quét hằng ngày sau đó. Ảnh không đọc được thì thử ba lần rồi bỏ qua ảnh,
  phần chữ vẫn được xem. Chưa thử với nhà cung cấp thật (test dùng bên giả và máy chủ HTTP giả).

### Căn cứ pháp lý của phần AI (do AI rà 24/12/2026)

Đã đọc bản Công báo: [Luật 91/2025/QH15](https://congbaocdn.chinhphu.vn/CongBaoCP/VanBan/2025/6/45578/57730-1-2025971-97291-2025-qh15.pdf) (01/01/2026),
[NĐ 356/2025](https://congbaocdn.chinhphu.vn/180507251028987904/2026/1/17/356signed-1768638052103952849513.pdf) (01/01/2026),
[NĐ 392/2026](https://congbaocdn.chinhphu.vn/180507251028987904/2026/10/30/470847-1793260356_v1_1793322377_signed.pdf) (15/11/2026, sửa NĐ 356 Điều 17–20, 25, 26),
[NĐ 330/2026](https://congbaocdn.chinhphu.vn/180507251028987904/2026/9/4/470339-1787824085_v1_1788483945_signed.pdf) (19/8/2026),
[NĐ 142/2026](https://congbaocdn.chinhphu.vn/180507251028987904/2026/5/18/469480-1778814202_v1_1779067280_signed.pdf) (01/5/2026). Luật 134/2025/QH15 (01/3/2026) CHƯA mở được bản Công báo: đọc
[bản đăng lại](https://ketoananpha.vn/luat-tri-tue-nhan-tao). Chưa thấy Danh mục hệ thống AI rủi ro cao của Thủ tướng: phải tra lại khi có.

| Câu hỏi | Trả lời | Căn cứ | Thành tính năng |
| --- | --- | --- | --- |
| Ai là bên kiểm soát, ai xử lý | Cửa hàng quyết định mục đích và phương tiện (bật, chọn nơi gửi, dùng hợp đồng của mình): bên kiểm soát. Người vận hành hệ thống và nhà cung cấp AI làm theo yêu cầu của cửa hàng: bên xử lý, phải có thoả thuận | Luật 91 Điều 2 khoản 7, 8; Điều 37 | Tắt sẵn; mỗi cửa hàng tự bật bằng khoá của mình; lưu ý nói rõ ai chịu trách nhiệm |
| Chữ, ảnh hàng hoá có là dữ liệu cá nhân không | Hàng hoá thì không. Ảnh có người, tên người thì có, là dữ liệu cơ bản. Khi đó cần sự đồng ý (từng mục đích, im lặng không phải đồng ý) hay một trường hợp miễn của Điều 19 | Luật 91 Điều 2 khoản 1, Điều 9, 19; NĐ 356 Điều 3 khoản 1, 6 | Ảnh bật riêng; che email, số dài (chỉ giảm rủi ro); chỉ gửi thứ công khai; hồ sơ khách, đơn, bình luận, form không gửi |
| Xử lý bằng AI | Đúng mục đích, trong phạm vi cần thiết, có biện pháp bảo mật và phân quyền | Luật 91 Điều 30; NĐ 356 Điều 10 | Quyền riêng, khoá mã hoá, không gửi lại thứ không đổi |
| Gửi ra nước ngoài cần gì, ai làm | CỬA HÀNG (bên chuyển) lập hồ sơ đánh giá tác động chuyển dữ liệu xuyên biên giới (Mẫu 09, kèm hợp đồng với bên nhận), nộp cơ quan chuyên trách thuộc Bộ Công an trong 60 ngày từ lần chuyển đầu. Điều 38 cho hộ kinh doanh, doanh nghiệp siêu nhỏ, nhỏ khỏi làm Điều 21, 22, KHÔNG phải Điều 20 | Luật 91 Điều 20, 38; NĐ 356 Điều 17, 18 sửa bởi NĐ 392 Điều 42, 43. Phạt 30–50 triệu nếu không lập hay nộp, 50–100 triệu nếu thiếu hợp đồng, thiếu đồng ý: NĐ 330 Điều 56 | Khai bên xử lý (`DataProcessors`) để `privacy` của core ghi sổ và nhắc; lưu ý nêu rõ hạn 60 ngày |
| Miễn vì dữ liệu "đã được công khai theo quy định của pháp luật" | KHÔNG dựa vào: chưa rõ website bán hàng có thuộc không | NĐ 356 Điều 17 khoản 3 điểm b | Không nhắc tới như một đường miễn |
| Minh bạch khi dùng AI | Gắn nhãn là cho nội dung do AI TẠO đưa ra công chúng; ở đây AI chỉ phân loại, kết quả chỉ nhân viên xem, có người quyết định. Xếp rủi ro thấp: không tương tác, không đưa nội dung ra công chúng | Luật 134 Điều 9, 10, 11, 15; NĐ 142 Điều 6, 9 khoản 3 điểm c, đ | `ai_matches` tách khỏi `matches`; tài liệu nói AI có thể sai; không tự ẩn, khoá |

- **Bật** đòi xác nhận đúng phiên bản lưu ý đang có hiệu lực (`ai/notice.json`, tiếng Việt và Anh). Phiên bản, giờ xác nhận nằm ở cài đặt; người xác nhận nằm ở nhật ký, theo event
  `moderation.ai_changed`. Luật đổi thì sửa file đó và đổi `version`.
- FPT là công ty Việt Nam nhưng chưa thấy văn bản nào nói cổng này chạy ở Việt Nam hay Nhật: khai "chưa biết nước" nên core vẫn nhắc như chuyển ra nước ngoài, cửa hàng phải hỏi họ.
- **Rủi ro của người vận hành, chưa kết luận:** NĐ 356 Điều 21 khoản 8 kể "dịch vụ xử lý dữ liệu cá nhân tự động dựa trên … trí tuệ nhân tạo" là dịch vụ phải có giấy chứng nhận (Điều 22). AI hiểu là không
  thuộc, vì mục đích là soát hàng hoá, dữ liệu cá nhân chỉ lẫn vào. CẦN LUẬT SƯ XEM trước khi bán rộng.

## Module `inventory`

Do phiên thiết kế `inventory` chốt 26/12/2026 (kho, sổ, giữ hàng) và 27/12/2026 (giá vốn, mua hàng, sê-ri, chuyển kho nhiều chuyến, kiểm kê mù, giao từng phần); sửa 28/12/2026 (đếm lại sau khi giải quyết phiếu chuyển, đổi hàng đang giữ, trần tiền một dòng, bước chờ duyệt, căn cứ pháp lý).

### Ranh giới

| Thuộc `inventory` | Thuộc module khác |
| --- | --- |
| Kho, số có sẵn, số đang giữ, lô và hạn dùng của từng lô, sổ kho, giữ hàng cho đơn, chuyển kho, kiểm kê, ngưỡng sắp hết và đề xuất nhập, nhà cung cấp, đơn mua và hàng về, số sê-ri, giá vốn của hàng đang có và của hàng đã đi | Hàng, biến thể, SKU, đơn vị, combo, cờ "theo lô / theo hạn": `catalog`. Đơn, khi nào giữ và giữ bao lâu: `orders`. Công nợ nhà cung cấp, hoá đơn mua vào, bút toán, giá vốn theo kỳ kế toán, chứng từ điện tử khi điều chuyển: `finance` |

- **Chỉ giữ ID biến thể,** không foreign key, không đọc bảng của `catalog`: tên, SKU, cờ theo dõi lấy qua `catalog::api::Catalog` theo lô ID, trước khi mở transaction ghi.
- **`catalog` không hỏi ngược `inventory`.** Website hỏi còn hàng ở `GET /inventory/public/availability` theo lô ID biến thể; muốn LỌC hay SẮP danh sách hàng theo tồn thì `catalog` nghe event
  `inventory.stock_out`, `inventory.stock_back`, `inventory.warehouse_changed` và giữ bản ghi riêng (mục Module `catalog`, "Lọc hàng còn / hết").
- **Số lượng là số nguyên đơn vị bán của biến thể** (`VariantInfo::unit`: cái, hộp). Không số lẻ: hàng bán theo cân thì biến thể khai đơn vị nhỏ (gam). `net_content` là lượng tịnh in trên nhãn, không phải đơn vị kho.
- **Chỉ hàng `physical` có tồn.** Combo không có tồn: giữ, trừ, hỏi tồn của combo là của từng món trong nó. Hàng số, dịch vụ: bỏ qua khi giữ, luôn coi là còn.

### Kho và ai bán được từ kho nào

- Kho thuộc một nút của cây tổ chức (`org_id`): kho của cửa hàng ở nút cửa hàng, kho tổng ở nút trên. Kho không dời nút: sổ của nó thuộc nút cũ, lập kho mới rồi chuyển hàng.
- **`serves`** nói nơi bán nào lấy được hàng của kho: `own_unit` (chỉ nút của nó), `units_below` (nút của nó và các nút dưới; mặc định), `everyone` (mọi nút của khách: cho website cả khách bán từ kho cửa hàng). Người của kho tự
  mở, không nút nào tự lấy được hàng của nút khác.
- Đơn lấy hàng theo `priority` (nhỏ trước). Ưu tiên MỘT kho đủ cả đơn; không kho nào đủ thì chia theo thứ tự (bên gọi cấm chia được). Kho tắt thì không bán, nhưng vẫn nhập, trừ hàng đã giữ, chuyển đi được. Kho của nút đang khoá thì không ghi gì, trừ việc làm nốt hàng đã giữ: chọn chiếc, trừ, nhả, hoàn.
- Xoá kho chỉ khi nó chưa có dòng sổ nào; đã có thì tắt.

### Số tồn và sổ kho

- **Ba tầng:** `inventory_stock` (một dòng mỗi kho × biến thể), `inventory_lot` (một dòng mỗi lô trong dòng trên; hàng không theo lô có đúng một lô mã rỗng), `inventory_entry` (sổ). Bất biến, có test so lại toàn bộ sau mỗi kịch bản: tổng dòng sổ = số của lô
  = phần của số tồn; số thứ tự dòng sổ của một dòng tồn liền mạch từ 1; số dư ghi ở dòng cuối đúng bằng số tồn.
- **Một cửa ghi:** chỉ `book.rs` đổi được ba bảng này, luôn cùng lúc, cùng transaction. Không có lệnh sửa, xoá dòng sổ; ghi sai thì ghi dòng ngược lại. Ngoại lệ duy nhất: người làm xoá tài khoản thì dấu tên họ trên dòng sổ được bỏ (dữ liệu cá nhân), số không đổi. Không
  dùng trigger chặn ở database: core cần chép và xoá dòng khi tách, gộp, xoá khách.
- **Bán được = có sẵn trong lô còn hạn − đang giữ.** Tính lúc hỏi, theo ngày Việt Nam, nên lô hết hạn lúc nửa đêm là thôi bán ngay, không chờ job.
- **Khoá:** mọi lệnh khoá chứng từ (lần giữ, phiếu chuyển, phiếu kiểm), rồi kho theo thứ tự ID, rồi các nút của cây tổ chức (kiểm quyền để ghi), rồi các dòng tồn theo thứ tự ID (`FOR UPDATE` trên PostgreSQL; SQLite một transaction ghi đã giữ cả database), rồi mới đọc lô. Lúc ghi còn kiểm lại số thứ tự sổ, và cột có `CHECK … >= 0`: sai ở đâu thì
  transaction hỏng, không có số âm.
- **Dòng sổ:** `receipt`, `issue`, `adjustment`, `count`, `transfer_out`, `transfer_in`, `hold`, `release`, `sale`, `return`, `cost` (khai lại giá vốn, số lượng không đổi); mang lý do (mã), người làm và loại (người, agent, hệ thống), tham chiếu chứng từ ngoài (chữ tự do), ID chứng từ trong kho, đơn giá nhập nếu có, và phần giá vốn dòng đó
  đem vào hay lấy ra. Chỉ người có `inventory.costs.read` thấy giá.

### Giá vốn

- **Giữ TỔNG giá vốn của lô, không giữ đơn giá:** bao nhiêu cái trong lô đã biết giá, chúng đáng bao nhiêu, bằng tiền gì (`worth.rs`). Hàng ra mang theo phần của nó, chia theo tỉ lệ bằng `Money::allocate`; cái cuối cùng mang hết phần còn lại. Đơn giá chỉ tính lúc hiện nên không bao giờ
  lệch đồng nào vì làm tròn: tổng các dòng sổ = giá vốn của lô, có test so sau mọi kịch bản.
- **Cách tính:** hàng không theo lô là **bình quân gia quyền sau từng lần nhập, theo từng kho**; hàng theo lô là **đích danh theo lô**. Tính riêng từng kho là lựa chọn của dự án: Thông tư 99 (dưới đây) đòi theo dõi theo từng địa điểm nhưng không nói bình quân phải tính theo kho hay chung cả đơn vị. Không có công tắc FIFO, giá bán lẻ hay chi phí chuẩn: luật cho chọn theo từng mặt hàng nhưng phải nhất quán giữa các kỳ, và sổ kho có đủ từng lần nhập, xuất để kế toán
  tính lại theo cách khác.
- **Chưa biết giá thì để trống, không đoán.** Hàng chưa có giá đi trước, phần đã biết giữ nguyên. Hàng tìm thấy thêm (kiểm kê, điều chỉnh, về thừa) lấy giá bình quân của lô CHỈ khi cả lô đã biết giá. Hàng cho không là giá 0, khác với chưa biết.
- **Trần:** tiền của một dòng nhập (đơn giá × số lượng, sau khi đổi tỷ giá nếu có) tối đa 100.000 tỷ đơn vị nhỏ nhất, kiểm trước khi đọc kho: quá là 422 ở đúng trường đó. Giá vốn của cả lô có trần cao hơn; hàng vào làm lô vượt trần đó thì hàng vẫn vào, phần đã biết giá giữ nguyên, phần mới vào là chưa biết giá tới khi người
  khai được giá vốn khai lại. Đơn giá của đơn mua làm một dòng vượt trần (gõ nhầm tỷ giá) thì người xem được giá vốn nhận lỗi 422; người không xem được thì hàng vẫn vào và giá vốn của lần nhận đó, cả chi phí mua về, là chưa biết. Chỉ lệnh khai giá vốn trả 409 `inventory.cost_too_large`.
- **Tiền tệ là tiền bán của khách** (`catalog.currency`); đơn mua bằng ngoại tệ thì nhập tỷ giá lúc nhận hàng. Lô đang có giá bằng tiền khác thì nhập thêm bằng tiền đó, hay khai lại giá cả lô. Hàng của hai khách khác tiền gộp về rồi chuyển vào chung một lô thì phần mới tới thành chưa biết giá.
  Đơn mua về dở ở khách kia thì khai lại giá của lô bằng tiền của khách này (`POST /inventory/costs`) rồi mới nhận tiếp.
- **Khai lại giá** (`POST /inventory/costs`, file `inventory.costs`): đơn giá cả lô, hay cộng thêm (hoá đơn cước về sau) và bớt (chiết khấu trả sau). Chỉ hàng còn trong kho đổi giá; hàng đã đi giữ giá đã mang theo, sửa kỳ đã qua là việc của kế toán. Quyền riêng `inventory.costs.manage`; AI agent gọi thì chờ người duyệt. Cộng thêm thì nêu `key`: gọi lại không cộng hai lần.
- Giá vốn đọc theo nút của KHO: `GET /inventory/unit-costs` của một nút chỉ tính các kho mà người hỏi được xem giá.
- Tồn có từ bản trước là chưa biết giá: khai một lần sau khi nâng.
- **Căn cứ** (do AI rà 27/12/2026; đã đọc bản gốc trên Công báo số 1563–1582 ngày 16/11/2025): **Thông tư 99/2025/TT-BTC**, hiệu lực 01/01/2026 (Điều 31), Phụ lục phần nguyên tắc kế toán hàng tồn kho:

  | Việc | Điểm |
  | --- | --- |
  | Bốn cách tính giá xuất: đích danh, bình quân gia quyền (theo kỳ hoặc sau từng lô hàng nhập về), nhập trước xuất trước, giá bán lẻ; thêm chi phí chuẩn khi đủ điều kiện. Chọn theo từng mặt hàng, nhất quán giữa các kỳ | 9 |
  | Giá trị hàng nhập gồm giá mua, thuế không được hoàn và chi phí để có hàng ở kho: đơn giá nhập vào là giá CHƯA gồm thuế được khấu trừ, chi phí mua về chia vào các dòng theo giá trị | 4, 6 |
  | Mua bằng ngoại tệ ghi theo tỷ giá giao dịch thực tế | 10 |
  | Theo dõi cả giá trị và hiện vật, theo từng địa điểm: mỗi kho một sổ | 12 |
  | Chênh lệch kiểm kê phải tìm nguyên nhân trước khi xử lý: lý do ghi theo từng dòng, không nêu thì vào sổ là "chưa rõ nguyên nhân" | 13a |

  Kiểm kê khi hết kỳ kế toán năm: Luật Kế toán 88/2015/QH13 Điều 40 (chỉ đọc nguồn thứ cấp). Doanh nghiệp nhỏ và vừa theo Thông tư 133/2016/TT-BTC, siêu nhỏ theo Thông tư 58/2026/TT-BTC từ 01/7/2026: chỉ đọc nguồn thứ cấp, chưa thấy điểm nào trái với cách làm này.
  Quà tặng, khuyến mại hạch toán riêng (điểm 7, 8): `inventory` chỉ cho giá vốn, ghi vào tài khoản nào là của `finance`.
  **Chứng từ khi chuyển kho** (do AI rà 28/12/2026; đã đọc bản gốc Nghị định 254/2026/NĐ-CP, Công báo số 402 ngày 16/7/2026, hiệu lực 01/7/2026):

  | Trường hợp | Chứng từ | Điểm |
  | --- | --- | --- |
  | Chuyển kho để tiếp tục sản xuất, kinh doanh trong một cơ sở kinh doanh | Không phải dùng hoá đơn điện tử | Điều 7 khoản 8 điểm a |
  | Người nộp thuế theo phương pháp khấu trừ điều chuyển cho chi nhánh, cửa hàng hạch toán phụ thuộc ở tỉnh, thành phố khác, hay giữa các chi nhánh, đơn vị phụ thuộc với nhau | Được chọn: hoá đơn giá trị gia tăng điện tử, hoặc phiếu xuất kho kiêm vận chuyển nội bộ | Điều 6 khoản 3 điểm d |

  Phiếu chuyển của module KHÔNG phải một trong hai chứng từ đó. Trường hợp nào phải lập thì người vận hành lập ở phần mềm hoá đơn và ghi số vào `reference`; chọn cách nào là việc của kế toán.

### Mua hàng

- **Nhà cung cấp** thuộc một nút; kho của nút đó và các nút dưới mua được. Không giữ tên người liên hệ, số điện thoại, email: kho không cần, mà đó là dữ liệu cá nhân. Mã duy nhất trong khách nhờ khoá trong code, không bằng chỉ mục: hai khách trùng mã vẫn phải gộp được.
- **Đơn mua** của một kho, nhiều dòng, mỗi biến thể một dòng. Không gửi gì cho nhà cung cấp, không đổi tồn. Sửa được khi còn mở: dòng đã có hàng về thì còn đó và không ít hơn số đã về. Người sửa không được xem giá vốn gửi lại đơn giá trống thì đơn giá cũ còn nguyên, và họ không đổi được thứ tiền của đơn có đơn giá. Đóng là thôi chờ phần còn lại (`closed`, hay `cancelled` khi chưa về gì). Không tự cấp số đơn, chỉ có `reference`.
- **Nhận hàng** nhiều lần, mỗi lần một phiếu nhập trong sổ. Về thừa là 409 trừ khi nói rõ `accept_more`. Lệnh nhận đòi đúng phiên bản vừa đọc, không nhận `*`: gửi lại cùng một chuyến thì 412, không vào kho hai lần.
- **Đề xuất nhập** (`GET /inventory/reorder`): hàng đang ở hay dưới ngưỡng, trừ đi thứ đang tới từ kho khác và từ đơn mua. Có `reorder_to` thì đề xuất tới mức đó, không thì vừa đủ để qua ngưỡng. Không tự đặt hàng.

### Hạn bán, chỗ để

- **`min_days_left`** (theo dòng tồn): lô còn ít hơn chừng đó ngày thì không giữ cho đơn MỚI. Ngày cuối được giữ ghi sẵn ở lô (`sell_until`), nên hỏi tồn không phải nối bảng. Đơn đã giữ từ trước vẫn giao được tới ngày cuối của lô: hứa rồi thì giữ lời.
  Hàng quá hạn không bao giờ bán được, không có công tắc. Căn cứ (do AI rà 28/12/2026): Luật An toàn thực phẩm 55/2010/QH12 Điều 5 cấm kinh doanh thực phẩm quá thời hạn sử dụng (chỉ đọc nguồn thứ cấp). Mức phạt với mọi loại hàng: Nghị định 98/2020/NĐ-CP Điều 17 (chỉ đọc nguồn thứ cấp), tới hết 31/01/2027.
  Từ 01/02/2027 Nghị định 444/2026/NĐ-CP thay nghị định đó, và Điều 17 mới chỉ còn hàng không rõ nguồn gốc và khoáng sản; hàng hết hạn chỉ còn được nhắc ở việc trưng bày, giới thiệu (Điều 31 khoản 1 điểm d) và hội chợ, triển lãm (Điều 32) (đã đọc [bản ký](https://datafiles.chinhphu.vn/cpp/files/vbpq/2026/12/444_2026_ndcp_17122026-signed.signed.pdf)).
  **Chưa xác định căn cứ xử phạt mới** cho việc BÁN hàng quá hạn sau ngày đó: chưa thấy văn bản nào nhận phần này, nghị định thay Nghị định 119/2017/NĐ-CP (chất lượng hàng hoá) còn là dự thảo. Vẫn chặn bán. **Tra lại:** 01/02/2027.
- **Chỗ để** là một chuỗi cho mỗi dòng tồn (`A-03-2`), dùng để in danh sách và kiểm kê theo khu bằng phần đầu chuỗi. Một mặt hàng nằm ở nhiều kệ thì chỉ ghi chỗ chính: theo dõi số lượng từng kệ là hệ thống kho lớn, chưa có nhu cầu.

### Số sê-ri

- **Ghi số là tuỳ chỗ, đã ghi thì phải đúng:** kho chưa quét số vẫn bán được. Nhưng số chiếc đã ghi ở một lô không bao giờ hơn số hàng nằm đó: hàng ra mà phần chưa ghi số không đủ thì 409 `inventory.serials_required` tới khi có người nói chiếc nào đi. Kiểm kê thấy thiếu cũng vậy: phải điều chỉnh đúng chiếc bị mất.
- Đơn thì chọn chiếc trước (`PUT /inventory/holds/{id}/serials`, với lần giữ của mọi module, vì người lấy hàng làm việc ở kho), chiếc đã chọn đi cùng lần trừ kế tiếp. Chọn lại thì thay. Đơn của `orders` mà chưa chọn đủ thì lệnh giao bị từ chối, đơn trở lại chờ giao: chọn xong bấm giao lại, hay sửa, huỷ như thường.
- **Chiếc người lấy hàng cầm trên tay quyết định lô:** chọn được chiếc ở lô khác cho phần mà lô đã giữ không đáp ứng (hết hạn, vỡ, bị mang đi, chỉ còn chiếc của đơn khác) và cho phần đặt trước đã tới lượt.
  Lúc chọn, phần giữ của đơn dời luôn sang lô đó, nên đơn tới sau không giành được nó. Từ đó lô ấy là lô của đơn: chọn lại thì chọn trong lô ấy, trừ khi nó cũng không còn đủ. Lô đã giữ còn đủ thì phải chọn ở lô đó; chiếc quá hạn không bao giờ chọn được. Một lần chọn tối đa 5.000 chiếc một biến thể.
- Một chiếc có MỘT dòng ở mỗi kho nó từng qua, kèm từng bước. Trong một khách, một số của một biến thể chỉ nằm ở một nơi (khoá theo biến thể), và một phiếu không nêu một chiếc hai lần. Hai khách cùng ghi một số thì gộp vẫn được, và cả hai dòng còn đó cho người gỡ.

### Giữ hàng

- **Khoá ngoài** duy nhất theo (khách, bên giữ, chỗ đặt khoá): module khác nêu tên nó và khoá (`HoldKey`), REST và MCP thì theo từng nút bán. Hai cửa hàng, hay cửa hàng và `orders`, chọn trùng khoá thì là hai lần giữ; không ai dò được khoá của nơi khác. Sổ của một kho thì ghi số chứng từ của mọi đơn đã lấy hàng ở kho đó, kể cả đơn của nơi khác. Gọi lại cùng khoá, cùng hàng: trả lần giữ đang có hay đã trừ, không giữ thêm. Cùng khoá mà khác hàng, hay lần giữ đã nhả, đã hết hạn: 409; bên gọi dùng khoá mới. Nhả, xác nhận, hoàn gọi lại cũng ra cùng kết quả; khoá hoàn riêng của từng lần giữ, dùng lại cho hàng khác của cùng lần giữ là 409.
- **Không bán âm:** giữ quá số bán được là 409, trừ khi biến thể ở kho đó (hay cả kho) cho đặt trước. Đặt trước làm số bán được âm, nhưng có sẵn không bao giờ âm: xác nhận trừ khi hàng chưa về là 409 `inventory.goods_not_here`.
  Phần đặt trước ghi ở một chỗ riêng của dòng tồn (`Lot::promise`), không lẫn với hàng đã giữ thật: đơn đặt trước xác nhận sớm không lấy được hàng của đơn đã giữ.
  Hàng vừa về thuộc về các đơn đặt trước đang chờ: đơn sau chỉ giữ được phần vượt quá số đó, phần còn lại của nó cũng là đặt trước. Đơn đặt trước nào tới sớm hơn thì lấy hàng trước: đơn sau xác nhận khi chưa đủ cho cả hai là 409; muốn giao đơn sau thì nhả đơn trước.
  Đơn đã giữ hàng thật luôn đứng trước mọi đơn đặt trước, kể cả khi lô của nó hết hạn hay bị mất và nó phải lấy hàng mới về.
- **Chọn lô lúc giữ** theo hạn gần nhất trước (FEFO), không lấy lô hết hạn. Xác nhận trừ lấy đúng lô đã giữ; lô đó hết hạn trong lúc giữ, hay hàng đặt trước vừa về, thì chọn lại lúc trừ.
- **Trạng thái nằm ở từng DÒNG của lần giữ** (phần lấy ở một lô của một kho): `held`, `committed`, `released`, `expired`, cùng hạn giữ của nó; đổi cùng transaction với số giữ của lô, nên số giữ của lô = tổng các dòng `held` của lô đó (`holds_adrift`,
  test nào có hàng ra vào cũng so). Trạng thái và hạn ghi ở lần giữ chỉ là tóm tắt để lọc và tìm lần quá hạn: còn dòng `held` thì là `held`, hạn là hạn xa nhất; hết thì `committed` nếu có dòng đã đi. Mọi lệnh khoá lần giữ rồi tính lại từ các dòng (`standing.rs`).
  Các dòng chỉ khác trạng thái nhau sau khi tách rồi gộp khách.
- **Lần giữ đã mất một phần** (dòng đã nhả hay hết hạn, trong khi dòng khác còn giữ hay đã đi) là 409 `inventory.hold_incomplete` khi trừ, gia hạn, hay giữ lại cùng khoá: trừ phần còn lại mà báo thành công thì đơn giao thiếu và không ai biết. Nhả thì được: nhả nốt phần
  còn giữ, rồi bên gọi xem trạng thái từng dòng và giữ lại phần còn cần bằng khoá mới. Có dòng đã đi mà không mất dòng nào thì trừ nốt, hoàn hàng như thường.
- **Thiếu vì phần kia ở khách khác** (nhánh đang tách): lần giữ ghi tổng số đã giữ lúc lập, các dòng ở đây cộng lại ít hơn thì là thiếu. Trừ và gia hạn phần ở đây vẫn được, nhưng câu trả lời mang `is_incomplete()` (REST: `incomplete`); giữ lại cùng khoá là 409 `inventory.hold_incomplete`.
- **Hạn giữ** do bên gọi đặt; không đặt là giữ tới khi nhả. Job theo phút nhả các lần quá hạn, mỗi lần một transaction. Xác nhận tới trước job thì vẫn được, dù quá hạn vài giây: hàng còn đang giữ cho chính nó; ai khoá trước thì thắng, bên kia thấy lần giữ đã đóng.
- **Lượt chạy theo lô** (nhả quá hạn, lô hết hạn, đối soát, gửi thông báo): một bản ghi lỗi thì ghi log, đếm vào `inventory_records_skipped_total` rồi đi tiếp. Lần giữ nhả không được thì thử lại sau 15 phút, không phải mỗi phút.
- **Đối soát** mỗi đầu ngày và ngay sau khi nhận dữ liệu tách / gộp: ghi lại tóm tắt sai của lần giữ; lô có số giữ khác tổng các dòng thì báo log lỗi và đếm vào `inventory_holds_adrift_total`, KHÔNG tự sửa vì không biết bên nào sai.
  Nhả một lần giữ mà lô không còn giữ đủ thì nhả đúng số còn lại, cũng báo và đếm: báo lỗi mãi thì lần giữ đó không bao giờ đóng được.
- **Giao một phần** (`commit_part`): trừ vài món, phần còn lại vẫn giữ; khoá riêng của từng phần chống trừ hai lần. Lấy chiếc đã chọn trước, rồi hàng còn ở lô đang giữ, rồi phần có hàng thay ở lô khác cùng kho, sau cùng là phần chưa có hàng. Giao một phần rồi nhả nốt thì lần giữ là đã đi nhưng `incomplete`.
- **Đổi thứ đang giữ** (`change`): nêu TẤT CẢ những gì đơn cần, kể cả phần đã đi; thêm thì giữ thêm, bớt thì nhả phần chưa có hay đã mất hàng trước, trong một transaction, thiếu một món thì không gì đổi. Không giữ ít hơn số đã đi.
  Chỉ bớt (hay không đổi gì) thì không tìm kho, nên kho đã tắt hay thôi phục vụ nơi bán đó không cản được; nêu tên đúng kho đang giữ thì cũng vậy. Cấm chia kho (`split: false`) xét cả phần đang giữ: hàng thêm phải lấy được ở kho đang giữ mọi dòng của đơn. Hàng đang giữ KHÔNG bị dời sang kho khác: đơn đang nằm ở hai kho
  thì bớt được, thêm mà cấm chia thì là thiếu hàng; muốn dời thì nhả rồi giữ lại bằng khoá mới. Gọi lại đúng lệnh đổi vừa xong thì ra câu trả lời cũ, kể cả khi đơn đã giao hết từ lúc đó; đã nhả hay hết hạn thì vẫn là 409, để bên gọi không tưởng hàng còn để dành.
- Lần giữ của module khác (`orders`) không nhả hay trừ tay qua REST được: chỉ module đó biết đơn đang ở đâu. REST chỉ đụng lần giữ do REST lập (bên giữ `api`). Ngoại lệ: lần giữ mà nút bán không còn ở khách này (mục Tách, gộp).
- `orders` không giữ hàng trong transaction của mình được (khác module): ghi đơn kèm khoá trước, gọi giữ, rồi xác nhận; đứt giữa chừng thì gọi lại cùng khoá, hay để lần giữ tự hết hạn.

### Điều chỉnh, kiểm kê, chuyển kho

- Xuất, điều chỉnh giảm, kiểm kê thiếu mà chạm vào hàng đang giữ cho đơn: 409, trừ khi nói rõ `take_held: true` (hàng vỡ, mất là chuyện có thật). Khi đó số bán được âm và đơn sẽ báo thiếu lúc trừ. Có sẵn thì không bao giờ xuống dưới 0.
- **Kiểm kê:** chênh lệch = số đếm − số sổ LÚC ĐẾM dòng đó, cộng vào số hiện tại lúc chốt: bán hàng giữa lúc đếm và lúc chốt không làm sai. Nhưng lô đã được sửa số SAU lúc đếm (kiểm kê, điều chỉnh tay, tồn đầu kỳ, phiếu nhập / xuất với lý do mất, tìm thấy, ghi sai, vỡ, hết hạn, "khác", giải quyết chênh lệch của phiếu chuyển, huỷ phiếu chuyển)
  thì dòng đó là 409 `inventory.corrected_since_counted`, phải đếm lại: không biết hai lần sửa có phải cùng một chỗ lệch hay không, đoán thì có thể trừ hai lần. Cái giá: hàng của phiếu chuyển thật sự về lại kho sau lúc đếm thì cũng phải đếm lại dòng đó, dù số không sai.
  Chiều ngược lại: kho đi đã được đếm (hay sửa tay) SAU lúc gửi rồi mới huỷ phiếu, khai phần tìm thấy hay trừ phần thừa, thì lần sửa đó có thể đã gồm số hàng này. Sổ chỉ biết có lần sửa cùng chiều, không biết nó gồm hàng nào, nên hỏi lại: 409 `inventory.corrected_since_sent`, người nào chắc là chưa gồm thì gửi `despite_correction: true`. "Sửa tay" gồm cả phiếu nhập / xuất với lý do vỡ, hết hạn, "khác". Hàng về lại mà lần sửa kia ghi vào MÃ LÔ KHÁC (đếm nhầm lô, nhập bằng lô mới) thì không nhận ra, vì chỉ so trong cùng một lô.
  **Giới hạn:** nhập, xuất, gửi, nhận, giao hàng là việc bình thường giữa lúc đếm và lúc chốt, nên không chặn. Hàng tới kệ và được đếm rồi mới có người bấm nhận thì vào sổ hai lần; hàng đi rồi, đếm xong mới bấm gửi thì ra sổ hai lần. Người đếm phải ghi hết hàng đã tới, đã đi trước khi đếm; mô tả của các lệnh nói rõ. File kiểm kê cũng vậy, nhờ cột `sequence` (số thứ tự sổ lúc
  xuất): nhập lại cùng file không trừ hai lần.
  Hàng của đơn xét một lần cho cả phiếu, nên hàng nằm nhầm lô (dòng bớt, dòng thêm) sửa được dù mọi thứ đang giữ. Với file thì xét theo từng lượt ghi của core (200 dòng): hai dòng của một cặp nằm ở hai lượt, hay có dòng hỏng làm core ghi lại từng dòng,
  thì dòng bớt có thể bị từ chối trong khi dòng thêm đã ghi, và số tồn thừa ra tới khi sửa nốt. Dòng bị từ chối có tên trong danh sách lỗi: nhập lại đúng dòng đó với `take_held` là `true`. Chạy thử cũng xét từng dòng nên báo thừa. Muốn chắc thì
  dùng phiếu kiểm kê. Core đã có cách khai nhóm dòng phải ghi cùng nhau, module chưa dùng (`CORE-REQUESTS.md`).
- **Chuyển kho hai bước:** gửi là trừ ở kho đi; hàng nằm ở phiếu (đang đi đường) tới khi kho đến nhận. Nhận thiếu thì phần thiếu ghi ở phiếu, không vào kho nào. Huỷ là hàng về kho đi. "Đang tới" của một kho tính từ phiếu, không giữ số riêng.
  Gửi được tới kho mình thấy hay kho ở nút trên (cửa hàng trả hàng về kho tổng). Hai kho ghi khác ngày sản xuất cho cùng một lô thì hàng tới vẫn nhận được và kho đến giữ ngày của nó; khác hạn dùng thì là lỗi.
  Mỗi dòng luôn đủ: đã gửi = đã nhận + đã về kho đi + coi là mất + còn thiếu, và giá vốn đi cùng hàng.
- **Nhận nhiều chuyến:** `more_coming` là còn chuyến sau, phiếu chưa xong. Không có nó thì phiếu xong, thiếu (hay về thừa, phải nói rõ `accept_extra`) là **chênh lệch**: báo người có `inventory.adjust` ở kho ĐI, vì hàng mất hay chưa trừ là của kho đó. Họ nói phần thiếu tìm thấy ở đâu, còn lại coi là mất (giá vốn
  của nó ở lại phiếu cho kế toán); phần thừa thì trừ ở kho đi hay không (`deduct_extra`). AI agent gọi thì chờ người duyệt, và không tự nhận thừa được. Kho đi ghi đủ số sê-ri thì
  không trừ thay được vì phiếu không biết chiếc nào đi nhầm: điều chỉnh đúng chiếc ở kho đi rồi đóng chênh lệch với `deduct_extra: false`.
  Phần thừa vào kho đến theo đơn giá LÚC GỬI, còn trừ bù ở kho đi thì theo đơn giá của nó lúc trừ: giá đổi giữa chừng thì hai dòng sổ khác tiền nhau, kế toán thấy cả hai.
  Nhận với `more_coming` đòi đúng phiên bản vừa đọc, không nhận `*`: gửi lại cùng một chuyến thì 412, không vào kho hai lần. Huỷ phiếu đã nhận một phần thì chỉ phần chưa nhận quay về; đó cũng là nói phần còn lại đi đâu, nên cần `inventory.adjust` ở kho đi như lệnh giải quyết chênh lệch, và AI agent hay lệnh qua MCP không làm được: họ nhận nốt, để người giải quyết chênh lệch. Huỷ kèm `despite_correction` cũng vậy. Huỷ phiếu chưa nhận gì thì chỉ cần `inventory.write`.
- **Kiểm kê không khoá kho:** cửa hàng vẫn bán và nhập trong lúc đếm, hai luật ở trên lo phần phát sinh; khoá thì phải đóng cửa hàng. Đổi lại người đếm phải đếm cả hàng đã lấy khỏi kệ cho đơn mà chưa rời kho.
  Theo khu: phiếu có `location`, danh sách phải đếm (`/sheet`) là các lô ở chỗ bắt đầu bằng chuỗi đó. Đếm mù (`blind`): người chỉ có `inventory.count` hay `inventory.read` không thấy số sổ và chênh lệch của phiếu tới khi chốt; người chốt (`inventory.adjust`) thấy, vì họ phải quyết. Người có `inventory.read` vẫn xem được tồn ở
  màn khác, nên người đếm chỉ nên có `inventory.count`: khi đó họ không thấy số sổ của phiếu nào tới khi chốt, kể cả phiếu mở không mù, và không mở được phiếu của nhánh khác. Phiếu đã chốt thì họ xem được số sổ của lần kiểm đó, không phải số lúc này.
- **AI agent không tự sửa tồn:** điều chỉnh tay, chốt kiểm kê, giải quyết chênh lệch, khai giá vốn, gỡ số sê-ri, trả khoá của lần giữ đều chờ người duyệt. Chỗ không có bước duyệt (điều chỉnh qua `POST /movements`, phiếu nhập / xuất với lý do mất, tìm thấy, ghi sai, vỡ, hết hạn hay "khác", `take_held`, nhận thừa so với phiếu chuyển hay đơn mua, huỷ phiếu chuyển đã nhận một phần, nêu tiền lúc hàng vào kho, file kiểm kê, tồn đầu kỳ, giá vốn) thì agent, và mọi lệnh qua MCP (cả tài khoản dịch vụ, app), bị từ chối: 403 `inventory.needs_a_person`. Agent vẫn nhập, xuất, nhận hàng theo đúng đơn mua (đơn giá là của đơn), giữ và trừ hàng: đó là ghi lại việc hàng ngày, sổ nói rõ agent làm, và quyền mua hàng là quyền riêng.
  **Qua MCP thì không ai duyệt được,** dù bên gọi là phiên của người, tài khoản dịch vụ hay app: cầm phiên đó có thể là một agent. Nên cả sáu lệnh chờ duyệt (`adjust_stock`, `post_count`, `settle_transfer`, `set_costs`, `remove_serials`, `free_hold_key`) đều bị module từ chối ở MCP với `inventory.needs_a_person`; agent gửi lệnh tới REST,
  nhận yêu cầu duyệt, và gửi lại đúng lệnh đó sau khi có người duyệt. Tài khoản dịch vụ và app gọi REST thì chạy theo quyền được cấp, như mọi module: khoá của một agent phải là loại agent.
- **Gọi lại lệnh lập phiếu** (phiếu nhập / xuất, điều chỉnh, chuyển, đơn mua): `key` tuỳ chọn, riêng của từng kho và từng loại lệnh, trả lại phiếu cũ; cùng khoá mà khác nội dung là 409. Có nó vì `Idempotency-Key` của core hết hạn và không theo kho sang khách khác.

### Quyền

Theo nút của KHO: `inventory.read`, `inventory.write` (nhập, xuất, chuyển, giữ hàng), `inventory.adjust` (điều chỉnh, phiếu nhập / xuất với lý do mất, tìm thấy hay ghi sai, chốt kiểm kê, giải quyết chênh lệch, huỷ phiếu chuyển đã nhận một phần hay kèm `despite_correction`, gỡ số sê-ri, lấy vào hàng đang giữ), `inventory.count` (mở phiếu kiểm và ghi số đếm), `inventory.purchase` (nhà cung cấp, đơn mua; nhận hàng về thì cần `inventory.write`), `inventory.manage` (kho, ngưỡng, đặt trước, trả khoá của lần giữ bị bỏ lại), `inventory.costs.read` (mọi con số giá vốn), `inventory.costs.manage` (khai lại giá vốn). Riêng giữ hàng tay (REST, MCP) và số bán được hỏi theo nút BÁN: nơi đó thấy hàng của mình và của nút trên, nút gốc thì thấy hàng của mọi chi nhánh; hàng khác trả lời như ID không có thật. Đơn đang giữ món nào, kể cả món trong combo, thì vẫn đổi được món đó, lấy thêm cũng được, dù nút bán vừa dời khỏi nơi có hàng: đơn đã bán món đó rồi. Điều chỉnh tách khỏi nhập / xuất vì đó là chỗ che được mất hàng.

### Hợp đồng cho module khác

`inventory::api::Inventory`: `availability` (tối đa 500 biến thể, số câu truy vấn không theo số biến thể), `hold`, `keep` (đổi hạn giữ), `release`, `commit`, `take_back` (hoàn, theo lần giữ đã trừ, có khoá riêng chống trùng), `commit_part`, `change`, `unit_costs` (giá vốn bình quân của hàng nơi bán lấy được; combo là tổng các món, thiếu một món thì không có). `HoldLine::cost`: giá vốn của phần đã đi và chưa về. Không kiểm quyền: bên gọi tự kiểm, và giá vốn không bao giờ cho người mua thấy.
Event, cùng transaction: `inventory.stock_changed` (kèm số thứ tự để bên nhận xếp đúng), `inventory.stock_low`, `inventory.stock_out`, `inventory.stock_back`, và event của kho, giữ hàng, chuyển kho, kiểm kê, nhà cung cấp, đơn mua, số sê-ri. Event không mang giá vốn.

### Tách, gộp khách, giao diện cần có

- Kho đi theo nút của nó, cùng tồn, lô, sổ, phiếu, phần hàng đang giữ: sổ ở hai bên vẫn khớp. Lần giữ lấy hàng ở cả hai bên thì mỗi bên một bản, mỗi bản giữ phần của kho mình; đơn chỉ trừ được phần ở khách của nó.
  **Phần bị bỏ lại** (nút bán đã sang khách kia nên không module nào ở đây nhả nó) thì hết hạn, hay người có `inventory.write` ở mọi kho của nó xem và nhả tay qua REST, MCP, dù do module nào lập. Danh sách `/holds` lọc theo nút bán nên chỉ người có quyền cả khách thấy chúng ở đó; người của kho mở theo số chứng từ trong sổ kho. Lần giữ không có dòng nào (dịch vụ, hàng số) thì cần quyền ở nút gốc.
  **Khoá trùng làm lượt gộp bị từ chối:** hàng của đơn nằm hết ở kho nhánh thì lần giữ đi theo nhánh; đơn ở lại mà giữ lại bằng đúng khoá cũ thì hai khách có hai lần giữ cùng khoá. Gỡ: ở khách mà nút bán của lần giữ không còn, nhả nó nếu còn giữ, trả khoá (`POST /holds/{id}/free-key`, tool `free_hold_key`, quyền
  `inventory.manage` ở mọi kho của nó), rồi gộp lại. Hàng nằm ở nhiều nhánh cùng tách thì làm ở từng khách. Chỉ trả khoá khi lượt gộp báo trùng: đơn không tìm ra lần giữ bằng khoá đó nữa, nên phần còn giữ của nó mang về từ khách kia, và hàng hoàn, là việc của người: lần giữ có khoá đã trả thì nhả, trừ, hoàn qua REST, MCP được, dù do module nào lập.
  Gọi lại bằng khoá cũ một lệnh lập phiếu (chuyển, nhập / xuất, đơn mua) sau khi tách: ra phiếu cũ ở khách đang giữ kho của khoá (kho đi, với phiếu chuyển), kể cả khi kho kia hay hàng không còn ở đó. Khách không có kho đó thì trả 404.
  Hoàn hàng gọi lại qua lượt tách: phiếu hoàn mang khoá có thể đã theo kho sang khách kia, nên lệnh gọi lại ở khách cũ ghi thêm một lần hoàn ở kho của nó. Đừng gọi lại lệnh hoàn cũ sau khi tách.
  **Giới hạn đã biết:** tài khoản bị xoá ở khách cũ trong lúc nhánh đang là khách riêng thì tên chỉ được bỏ ở dữ liệu khách cũ đang có. Lượt dọn mỗi đêm bỏ nốt ID đó ở nhánh, hay ở khách nhận sau khi gộp về; trong vòng một ngày ID còn ở dòng sổ và phiếu (chỉ ID, không có tên hay liên hệ).
  **Gộp về:** mỗi dòng mang trạng thái của nó về cùng kho, nên phần đã trừ, đã nhả hay còn giữ ở mỗi bên đều đúng, dù một hay cả hai bên đã đổi; tóm tắt của lần giữ được tính lại ngay sau lượt gộp. Hai bên gia hạn khác nhau thì hạn xa nhất thắng. Trước đây trạng thái nằm ở lần
  giữ và bản của khách nhận thắng cả cụm, nên phần kho bên kia đã trừ vẫn bị coi là đang giữ. Không dùng hook gộp của core: móc sửa dòng có ở cả hai bên lúc gộp (`RelocationCheck`) chưa thuộc phần ổn định, và để dòng tự mang trạng thái thì không cần tới nó.
  Database đã tách, gộp bằng bản trước: migration `m0002_hold_parts` lấy trạng thái từng dòng từ SỔ KHO (sổ đi theo kho nên luôn đúng), lượt đối soát ghi lại phần tóm tắt. Dừng hết máy chủ bản cũ trước khi nâng qua migration này: lần giữ do bản cũ trừ hay nhả sau đó vẫn đọc ra là đang giữ. Đang có nhánh tách dở thì gộp về trước khi nâng: tổng số đã giữ của lần giữ cũ lấy từ các dòng đang thấy, nên không biết phần ở khách kia.
  Lùi migration này ở database từng có lô lệch thì lần giữ đã nhả thiếu đọc lại từ sổ là còn giữ.
  Hai bên cùng dùng một khoá hoàn cho cùng một lần giữ thì vẫn gộp được: khoá hoàn duy nhất theo cả kho.
  Phiếu chuyển đang đi đường giữa hai bên đi theo kho gửi và không nhận được nữa: nhận hay huỷ hết TRƯỚC khi tách. Đã lỡ thì ở khách của kho GỬI: huỷ (hàng thật ra chưa đi), hoặc xác nhận đã giao (`POST /transfers/{id}/settle`, phiếu thành `handed_over`) rồi bên kia nhập kho bằng tay kèm giá vốn. Để nguyên tới khi gộp về thì lại nhận được.
  Đơn mua đi theo kho của nó, kèm nhà cung cấp. Dòng nào là sản phẩm của nút TRÊN (ở lại khách cũ) thì khách mới không nhận được, 404 `inventory.variant_not_found`; các dòng khác vẫn nhận được. Đợi gộp về, hay đóng đơn khi không chờ nữa.
  Hàng đang nằm ở kho mà sản phẩm của nó ở lại nút trên thì khách mới vẫn xuất, điều chỉnh, kiểm kê, chuyển đi được, nhưng không nhập thêm và không giữ để bán được. Kho đang có sổ của món nào thì luôn xuất, điều chỉnh, đếm, đổi cài đặt món đó được: cũng vậy khi dời nút, gộp vào dưới nút khác, hay hàng của chi nhánh hoàn về kho tổng. Chuyển đi thì tới được kho cùng nút, kho đang có sổ của nó, hay kho của nút thấy được nó.
  File kiểm kê, giá vốn gọi hàng bằng SKU nên không dùng được cho món mà `catalog` ở đây không biết: đếm bằng phiếu kiểm.
  Lô mới của món mà `catalog` ở đây không biết thì theo các lô đang có: có lô nào ghi hạn dùng thì lô mới cũng phải có hạn.
  Phiếu kiểm kê mở lúc tách mà có dòng của món khách mới không biết: đếm lại dòng đó là 0 rồi chốt.
  Lần giữ đã giao một phần: gọi lại phần cũ ở bên nào cũng không trừ thêm. Đổi thứ đang giữ thì phải đợi gộp về, vì không biết bên kia còn giữ gì.
- Trang quản trị phải có `/inventory/stock`, `/inventory/lots`, `/inventory/purchases` (nhận `org_id`), `/inventory/transfers` và `/inventory/transfers/{id}`, là chỗ thông báo mở tới.
- **Khi nâng qua `m0004_costs_and_papers`:** dừng hết máy chủ bản cũ trước. Bản cũ trừ hàng mà không trừ giá vốn, nên lệnh của nó bị database từ chối hoặc để sổ lệch. Phiếu chuyển cũ nhận thiếu được coi là đã mất phần thiếu, không mở ra chờ giải quyết.
- **Giới hạn đã biết:** giá vốn đi theo hàng, nên người xem giá ở kho nhận (chuyển tới, hoàn về) biết giá của phần vừa tới dù nó từ kho họ không xem được giá; người khai được giá vốn mà không có quyền xem vẫn dò ra được giá, nên giao hai quyền cùng nhau; đơn đã giữ thật mà mất hàng được chừa phần thay ở lô còn đủ ngày, nên đơn đặt trước có thể phải đợi đơn đó đi trước dù còn lô ít ngày hơn; giá vốn không tính lại lùi thời gian; chi phí mua về chỉ chia theo giá trị (không theo cân nặng); `promotions` chưa dùng giá vốn cho quà tặng.

## Module `orders`

Do phiên thiết kế `orders` chốt 26/12/2026 (phần 1). Việc để lại cho phần 2 ở cuối mục.

### Ranh giới

| Thuộc `orders` | Thuộc module khác |
| --- | --- |
| Giỏ hàng, đặt hàng, đơn và vòng đời của nó, số đơn, thuế và giảm giá CỦA ĐƠN, bản ghi tiền vào / tiền hoàn, trả hàng, cách bán của một nút (cách trả tiền, hạn, cách làm tròn thuế), phí giao cố định đơn giản | Hàng, giá, nhãn thuế, điều kiện bán, cách chia combo: `catalog`. Khách, nhóm giá, sổ địa chỉ: `customers`. Tồn, giữ, trừ, nhập lại: `inventory`. Tính phí và vận đơn: `shipping`. Chương trình giảm giá, mã: `promotions`. Hoá đơn, sổ, doanh thu thật: `finance`. Nối với đối tác thanh toán: module cổng thanh toán |

- **Đơn là bản chép.** Tên, SKU, đơn vị, giá, nhãn và mức thuế, địa chỉ, liên hệ, cách trả tiền, hạn đổi trả đã hứa đều chép vào đơn lúc đặt. ID của module khác chỉ để dẫn tới. Có test đổi mọi thứ ở `catalog`, `customers` rồi so lại đơn.
- **Chạy trọn vẹn khi chưa có module sau.** Phí giao: bảng phí cố định theo nút, theo tỉnh, miễn phí từ một mức. Giảm giá: nhân viên có quyền riêng gõ tay. Không có cổng: tiền mặt khi nhận, hay chuyển khoản và nhân viên xác nhận.
- **Chỗ cắm** (`orders::api`): `Payments` (nhiều cổng, mỗi cổng một tên), `ShippingRates` (một), `Discounts` (một). Module sau đưa phần của nó cho kernel trong `start`: `contribute::<dyn Payments>`, `provide::<dyn ShippingRates>`, `provide::<dyn Discounts>`; `orders` đọc qua `Later` / `LaterContributions` (27/12/2026, thay ba hàm `plug_…`).
  - **`orders` hỏi gói của khách, module cắm vào thì không:** `for_tenant` chỉ đưa ra phần của module có trong gói. Riêng việc của đơn ĐÃ có (hoàn tiền qua cổng cũ, giữ và nhả lượt giảm giá) thì không xét gói, để gói đổi giữa chừng không làm kẹt tiền của ai.
  - Mỗi lần tính đơn hỏi MỘT lần có module giảm giá hay không, rồi dùng câu trả lời đó cho cả tiền hàng lẫn phí giao: gói đổi giữa hai bước không cho ra một đơn tính nửa này nửa kia.
  - Hai cổng cùng tên, hay tên không hợp lệ: cổng đăng ký sau không được dùng và có một dòng log lỗi ở lần dùng đầu tiên (trước là lỗi khởi động; phần góp của module đứng sau chỉ biết khi mọi module đã chạy). Đơn chỉ giữ TÊN cổng, nên đổi thứ tự hai cổng trùng tên là hoàn tiền sang nhầm cổng: tên cổng phải duy nhất và không bao giờ đổi.
- **Điểm thưởng** (27/12/2026) KHÔNG đi qua `Discounts`: chỗ cắm đó một người dùng và là của `promotions`. `orders` gọi thẳng `customers::api::Loyalty` (module nó vốn đã đứng trên) ở bốn chỗ: tính giá, lấy điểm sau khi lấy lượt khuyến mại, trả điểm khi bỏ lần đặt, và kể lại mọi event của đơn. Khoản trả bằng điểm là một dòng `points`
  trong khoản giảm của đơn, giữ số điểm và phần chia theo dòng (m0006), nên trả một món thì phần điểm của đúng món đó về. Lùi m0006: khoản đó thành khoản giảm tay, tiền của đơn không đổi, nhưng lần trả hàng sau không trả điểm nữa.
- **Hợp đồng `Discounts`** (mở rộng 26/12/2026 cho `promotions`): hỏi hai lần, `offers` cho tiền hàng rồi `shipping` cho phí giao, vì phí chỉ biết sau khi người mua chọn cách giao mà bảng phí lại xét tiền hàng SAU giảm. Bên cắm được trả khoản đã chia sẵn theo dòng (`Reduction::Lines`); `orders` trừ đúng
  số đó rồi mới tính thuế, không chia lại. Mã không dùng được thì lúc xem trả `refused_codes` kèm lý do, lúc đặt là lỗi của bên cắm. Đơn chép tên khoản giảm (`reference`), số tiền tính trên đó và câu giải thích, nên sửa hay xoá chương trình không đổi đơn. Lùi `m0004_discount_copy` xoá các dòng giảm phí
  giao khỏi sổ khoản giảm của đơn; con số của đơn không đổi. Chỉ người mua thấy lại mã họ đã gõ; nhân viên thấy tên khoản giảm và `with_code`. Mã gõ sai đếm theo `Typist`: một tài khoản một bộ đếm ở mọi chỗ gõ, API key của nó đếm riêng.
- **Mức miễn phí giao xét trên tiền hàng sau khuyến mại nhưng TRƯỚC khi trừ điểm** (`shipping::counted`), và hàng có giá của hạng thì tính theo giá mọi người trả: điểm và giá hạng là phần thưởng, dùng chúng mà mất miễn phí giao thì người mua trả nhiều hơn lúc không dùng. Con số đó (`ShippingQuery::goods_minor`) cũng là số mà bảng phí theo giá trị đơn của `shipping` xét.
- **Phí giao do module cắm vào chỉ thay bảng phí ở đây khi nó nói đã sẵn sàng cho nơi bán đó** (`ShippingRates::ready`): cài thêm module mà chưa đặt gì thì cửa hàng vẫn bán như cũ.
- **`orders` gọi module khác, không ai gọi ngược**, và không bao giờ gọi trong transaction ghi.

### Giỏ và đặt hàng

- Giỏ chỉ có biến thể và số lượng. Không lệnh nào nhận giá; tên, giá, còn hàng hỏi lại mỗi lần xem. Người đăng nhập có giỏ của tài khoản; khách vãng lai mở giỏ bằng khoá 256 bit máy chủ cấp một lần, database giữ băm. Mỗi website một giỏ. Gộp giỏ khi đăng nhập chỉ cộng một lần dù gọi nhiều lần.
- Khoá giỏ, mã mở đơn nằm trong THÂN request: địa chỉ vào nhật ký truy cập, còn header riêng thì core không cho trình duyệt gửi từ tên miền khác. Vì vậy xem giỏ, xem đơn của khách vãng lai là `POST`.
- **Người mua gửi lại tổng tiền họ đã thấy** (`expected_total_minor`). Tổng tính lúc đặt mà khác thì 409, không đặt gì.
- **Ba bước**, vì kho là module khác: ghi đơn ở trạng thái `placing` kèm khoá giữ hàng (chưa là đơn: không ai thấy, chưa có số) → giữ hàng → thành đơn thật (cấp số, bỏ hàng khỏi giỏ, lịch sử, event, giờ hết hạn, một transaction). Đứt ở đâu thì gọi lại cùng khoá là làm tiếp từ đó;
  không ai gọi lại thì sau 10 phút job bỏ lần đặt và nhả hàng: người mua không nhận được câu trả lời thì đơn không được tự mọc lên. Thiếu hàng: không gì được ghi, giỏ còn nguyên.
- **Khoá đặt hàng** (`checkout_key`) duy nhất theo người đặt (tài khoản, giỏ, nút của nhân viên). Cùng khoá mà lệnh khác là 409. Gửi lại trả đúng đơn cũ, cả mã mở đơn. Một giỏ chỉ thành một đơn dù gửi bằng hai khoá cùng lúc (hai thẻ trình duyệt): lần sau nhận `orders.cart_empty`, hay `orders.cart_changed` khi giỏ không còn đủ hàng của lần đặt đó. Phần người mua thêm vào giỏ trong lúc đang đặt thì ở lại giỏ.
- **Số đơn** `DH<năm tháng ngày>-<số thứ tự trong ngày>`, ngày Việt Nam, duy nhất trong khách thuê, cấp trong transaction thành đơn nên không thủng. Số dễ đoán nên không mở được gì. Gộp hai khách thuê thì hai đơn có thể cùng số (`number_space` tách hai dãy): tìm theo số ra cả hai.
- **Khách vãng lai** xem, huỷ, trả tiền, xin trả hàng bằng số đơn + mã 256 bit dẫn xuất từ khoá của máy chủ (`HMAC` trên ID đơn), database chỉ giữ băm. Mã có trong câu trả lời lúc đặt và thư đầu tiên. Mọi cách sai trả lời giống hệt nhau; đếm theo địa chỉ mạng. Khoá máy chủ đổi thì thư
  mới không dựng lại được mã cũ, nhưng mã người mua đang giữ vẫn dùng được.
- Khách vãng lai đặt hàng KHÔNG tạo hồ sơ khách: email, số điện thoại họ gõ chưa ai kiểm, tự nối vào hồ sơ có sẵn là đưa đơn của người này cho người kia.
- Nhân viên nhập đơn hộ chỉ chọn được khách mà họ xem được (`customers.read` ở nút của khách, hay `orders.write` ở đó): đơn cho thấy liên hệ và giá nhóm của khách. Khách khác thì như không có.
- Trần mỗi đơn của một sản phẩm đếm cả hàng mua lẻ lẫn hàng trong combo.
- Khách bị chặn bị từ chối với một câu chung, không nói là bị chặn. Trần đơn theo giờ: 30 mỗi địa chỉ mạng hay tài khoản; máy chủ của website gọi hộ bằng API key có trần riêng 6.000.

### Tiền và thuế

- **Đơn → dòng → phần.** Dòng là thứ người mua đặt. Phần là đơn vị tính thuế, giữ kho và trả hàng: hàng thường một phần, combo mỗi món một phần (`split_bundles`, lưu kết quả vào đơn), phí giao một phần. Mọi số của dòng và đơn là TỔNG các phần, một lời gọi `Policy::total` cho cả đơn. Database có `CHECK`
  cho các đẳng thức; test `audit` soát lại mọi đơn sau mỗi kịch bản, và một test 4.000 đơn ngẫu nhiên.
- **Cách làm tròn thuế** (`tax_method`) là cài đặt theo nút, nút gần nhất thắng, mặc định `per_rate`. Hai cách chỉ khác phần tách thuế, người mua trả như nhau. Nút chưa đặt gì thì theo mặc định của thư viện tiền.
- **Thuế dự tính lúc đặt, chốt lúc GIAO cho người mua** (không phải lúc đưa cho vận chuyển): mức của ngày đó theo giờ Việt Nam. Mức đổi giữa hai mốc (8% tới hết 31/12/2026, 10% từ 01/01/2027) thì **số người mua trả giữ nguyên từng phần**, chỉ tách lại chưa thuế / thuế; cửa hàng chịu phần chênh. Đơn giữ
  cả mức và số thuế dự tính (`quoted_…`) để đối chiếu. Cách làm tròn lúc chốt là cài đặt của ngày chốt.
- **Ghi "đã giao" muộn thì nêu ngày giao thật** (`delivered_at`, mặc định bây giờ; cả ở `Orders::delivered` cho module vận chuyển): thuế chốt theo ngày đó. Không ở tương lai, không trước lúc hàng rời cửa hàng. Lùi quá 7 ngày cần thêm quyền `orders.deliveries.backdate`, vì chọn ngày là chọn mức thuế và kỳ kê khai; con số
  7 là lựa chọn. Lịch sử giữ người ghi và lúc ghi. Đã ghi rồi thì ngày không đổi được nữa (`orders.already_delivered`). Module khác tự kiểm quyền này (`orders::api::BACKDATE`) khi ngày do người gõ.
  Giới hạn: lúc rời cửa hàng là lúc bấm "giao cho vận chuyển" (kể cả khi máy chủ dừng giữa chừng và job làm nốt sau); bấm cả bước đó muộn thì không lùi được tới trước nó. Module vận chuyển nêu được lúc hàng rời cửa hàng thật (`Parcel::left_at`), không trước lúc đặt đơn.
- **Hạn trả hàng tính từ lúc GHI là đã giao** (`delivery_recorded_at`), không từ ngày giao thật: trước lúc ghi thì người mua chưa xin trả được, ghi muộn không được ăn mất hạn của họ.
- Giá sỉ chưa thuế: cộng thuế chung một lần, rồi hạ xuống giá mọi người trả nếu làm tròn khiến nó cao hơn. Hàng chưa có nhãn thuế: đơn ghi rõ "chưa biết" (`tax_known`, mức rỗng), không tự coi là 0%; có nhãn trước lúc giao thì chốt theo nhãn đó.
- Phí giao chịu mức của `shipping_tax_category`, mặc định `vat.standard_reducible`. Đơn có nhiều mức thuế: phí giao tính theo mức của chính nó, không chia theo hàng. Đây là lựa chọn; chưa thấy văn bản nói riêng.
- **Tổng tiền chỉ giảm được**, không bao giờ quá số người mua đã đồng ý (`agreed_minor`, có `CHECK`). Đổi hàng, đổi số lượng: huỷ và đặt đơn mới.
- **Ba con số** `paid`, `refunded`, `returned` quyết mọi thứ về tiền (`balance.rs`): còn nợ, phải hoàn, trạng thái thanh toán đều suy ra từ đó. Không hoàn quá số đã nhận, kể cả khi nhiều lệnh cùng lúc. Trả hàng hoàn đúng số thuế ĐÃ LƯU của lần bán, chia từng cái, nên trả hết thì hoàn đủ từng đồng.

### Vòng đời

| Trạng thái | Đi tiếp | Ai huỷ được |
| --- | --- | --- |
| `pending` chờ xác nhận | `confirmed` | người mua, cửa hàng, hết hạn |
| `confirmed` đã nhận đơn (hợp đồng có từ đây) | `preparing`, `shipped` | người mua, cửa hàng, hết hạn trả tiền |
| `preparing` đang chuẩn bị | `shipped` | cửa hàng |
| `shipped` đã đưa cho vận chuyển | `delivered`, hay quay về vì không giao được (thành `cancelled`) | không ai |
| `delivered` đã giao, thuế chốt | `completed`, tự đóng khi hết hạn trả hàng và không còn nợ gì | không ai |

- Trạng thái thanh toán và giao hàng là hai cột riêng. Mỗi bước có quyền riêng, một dòng lịch sử chỉ ghi thêm, một event cùng transaction; làm lại bước đã xong thì không thêm gì.
- Đơn không phải tiền mặt khi nhận thì phải trả đủ mới chuẩn bị, giao được. Quá hạn trả tiền (`payment_hours`, 24 giờ), hay cửa hàng quá hạn trả lời đơn trả tiền khi nhận (`answer_hours`, 72 giờ) thì đơn tự huỷ. Đã trả đủ (kể cả vì cửa hàng giảm nốt phần còn nợ) thì không tự huỷ. Đơn 0 đồng thì chờ cửa hàng nhận; nhận rồi thì không tự huỷ.
- Tiền tới sau khi đơn đã huỷ, hay sau khi một phần hàng đã trả về (người giao thu hộ rồi mới chuyển lại), vẫn được ghi, và thành tiền phải hoàn: tiền thật thì không được làm như không thấy. Trần ghi tay là số người mua đã đồng ý trả (`agreed_minor`) trừ số đã trả, nên chuyển đủ rồi cửa hàng mới giảm giá thì vẫn ghi đủ, phần thừa thành tiền phải hoàn; và không bao giờ thấp hơn số đơn còn nợ, vì hoàn phần trả dư rồi mới đảo một khoản ghi nhầm thì đơn lại thiếu tiền. Đơn có khoản thu đã đảo thì trần chỉ trừ phần ghi tay, để ghi lại được số đúng dù cổng cũng đã báo tiền. Bình thường thì trừ cả tiền cổng báo, để một lần chuyển không bị ghi tay lần nữa.
- Còn nợ tiền hoàn, hay khoản hoàn qua cổng chưa có kết quả, thì chưa đóng được đơn; hạn phải hoàn vẫn chạy trong lúc chờ (`refunding_minor`).

### Đơn và kho

- Cột `stock` là Ý ĐỊNH với kho (`to_hold`, `to_keep`, `to_release`, `to_commit`, `to_take_back`), ghi cùng transaction với đơn; làm xong thì đổi thành kết quả. Lệnh vừa ghi làm luôn; đứt giữa chừng thì job mỗi 15 phút làm nốt. Đổi kết quả bằng so-rồi-ghi trên cả giá trị lẫn giờ của nó. Hai lệnh đổi hạn giữ chạy song song thì lệnh gọi kho sau đọc lại đơn; khác hạn thì ghi lại ý định `to_keep` rồi mới gọi kho lần nữa, nên kho lỗi lúc đó thì job vẫn làm nốt. Giới hạn: máy chủ dừng, hay database lỗi, đúng giữa lúc lệnh cũ vừa ghi đè hạn ở kho và lúc ghi lại được `to_keep` thì hạn ở kho sai. Đơn không có hạn thì lượt gia hạn hằng tuần sửa; đơn còn hạn thì tới lệnh sau đụng tới kho. Hạn sai tới trước thì kho nhả hàng của đơn: lúc giao, đơn giữ lại bằng khoá mới, hết hàng thì báo thiếu. Job đi hết mọi việc dở bằng con trỏ, việc không bao giờ xong được không chắn việc sau.
- Khoá giữ hàng là `<ID đơn>:<lần>`: khoá đã nhả không dùng lại được nên giữ lại là lần mới. Lần giữ nào cũng có hạn: theo hạn của đơn cộng một giờ, đơn không có hạn thì 30 ngày và job đầu ngày gia hạn mỗi tuần. Đơn sang khách thuê khác thì không ai nhả hộ được, nên hàng phải tự về.
- Hàng mất giữa chừng (vỡ, thất lạc): đơn thành `short`, báo cửa hàng; người quyết giữ lại khi hàng về, hay huỷ. Không tự huỷ đơn đã nhận.
- **Lần giữ thiếu** (một phần ở kho của khách khác, hay đã mất lúc tách rồi gộp; `Hold::is_incomplete`): đơn không bao giờ giao theo nó. Nhả phần còn giữ, nhập lại phần kho đã trừ vì hàng chưa rời cửa hàng, rồi giữ lại đủ cả đơn bằng khoá mới; không đủ thì đơn `short`. Huỷ đơn cũng nhập lại phần đã trừ. Vừa gộp khách xong thì mọi lần giữ cũ của mọi đơn được nhả hay nhập lại một lượt: phần ở kho bên kia chỉ tới lúc đó mới với tới được.
  Số phải nhập lại đọc từ các dòng của lần giữ, mỗi dòng chỉ ở một khách, nên làm lại qua lượt tách, gộp không nhập hai lần.
- Đơn đã giao từ kho của hai khách mà hàng quay về (không giao được, hay trả hàng): nhân viên nhập kho bằng tay. Phiếu nhập lần trước có thể nằm ở khách kia nên không gọi lại được. Xem sổ kho trước khi nhập: máy chủ dừng giữa lúc nhập lại rồi mới tách thì hàng có thể đã nhập rồi.
- Giới hạn: hai lệnh giao cùng một đơn đang chạy dở vắt ngang đúng lượt tách khách, thì lệnh sau có thể nhập lại phần kho ở đây của đơn mà lệnh trước vừa giao xong: kiểm kho sẽ thấy thừa.
- Giới hạn: một món đổi thành loại không cần kho, đơn giữ lại hàng, rồi món đó đổi về hàng phải lấy từ kho: giao đơn không trừ kho món đó.
- Giới hạn: cả lần giữ đã đi theo kho sang khách kia mà đơn ở lại giữ hàng trước lượt hỏi lại kho (bấm giao ngay sau lượt tách, hay gửi lại lệnh đặt hàng bị đứt) thì nó giữ lại bằng đúng khoá cũ, và lượt gộp sau này báo trùng khoá. Chỉ khi đó mới trả khoá ở khách kia (mục Module `inventory`, Tách, gộp khách).
- **Thứ tự khoá:** đơn → cây tổ chức → trả hàng, khoản tiền → giỏ → bộ đếm số đơn.

### Thanh toán, trả hàng

- **Không giữ tiền người mua**, không ví, không số dư. Chỉ ghi: số tiền, cách trả, trạng thái, số giao dịch của ngân hàng hay đối tác. Không trường nào nhận số thẻ; có test soát tài liệu API.
- **Một số giao dịch là một lần tiền đi**, trong một đơn: ghi tay hai lần, viết hoa thường hay cách khoảng khác nhau, ghi khác cách trả, ghi tay rồi cổng báo hay ngược lại đều ra một khoản; khác số tiền là 409. Hoàn tay cũng vậy. Giữa các đơn: số của cổng duy nhất trong khách thuê. Khoá của lệnh ghi tay cũng chỉ dùng được một lần: cùng khoá mà đổi số giao dịch là 409. Giới hạn: khoá mới gửi kèm số giao dịch ĐÃ ghi thì nhận lại khoản cũ, và khoá đó không được nhớ. Cổng báo nhiều lần, báo sai thứ tự, người mua trả hai lần, trả thiếu: ghi đúng tiền thật, phần thừa thành tiền phải hoàn.
- Hoàn qua cổng: giữ chỗ số tiền trước rồi mới gọi; không rõ kết quả thì hỏi lại bằng đúng ID đó, không bao giờ hoàn hai lần. Đối tác nói từ chối rồi lại báo đã hoàn: ghi là đã hoàn; nếu trong lúc đó đã hoàn cách khác thì báo lỗi, phải có người xử lý với đối tác. Cổng đã gỡ hay không trả lời nữa: nhân viên tra ở đối tác rồi ghi kết quả (`/refunds/{refund_id}/settle`, quyền `orders.refund`), từ đó mới hoàn cách khác được. Người ghi "đã hoàn" mà cổng báo từ chối thì tin cổng: tiền lại thành phải hoàn. Cổng đã xác nhận thì không ai gỡ được nữa. Người nối nhầm với một dòng ghi tay rồi biết là tiền không đi (tự ghi lại, hay cổng báo từ chối) thì khoản đó được gỡ ra, còn dòng ghi tay phải có người đảo. Cổng báo một số KHÁC số của dòng ghi tay đã nối thì là hai lần chuyển, tính cả hai (có cảnh báo trong log); nhân viên chép số của ngân hàng còn cổng báo mã riêng của nó thì phải đảo dòng ghi tay. Đảo dòng ghi tay trước thì ngược lại: khoản của cổng được tính trở lại, tới khi có người hay cổng nói là không đi. Hạn phải hoàn không bao giờ lùi: có hai mốc nợ thì lấy mốc cũ hơn (giới hạn: chốt đi chốt lại một khoản cũ sau khi đã hết nợ rồi nợ lại thì mốc có thể sớm hơn thật, không bao giờ muộn hơn). Đã ghi tay chính lần chuyển đó thì khoản chờ đóng lại, không tính hai lần; một dòng ghi tay chỉ thay cho một khoản, nối thẳng bằng `recorded_as`, vì có cổng dùng một số cho nhiều khoản hoàn và báo lại tin cũ. Giới hạn: cổng đang được nhờ đúng lúc nhân viên ghi "không hoàn" thì có thể vẫn trả, và lỗi `orders.payment_conflict` nói ra điều đó. Ghi tiền vào, hoàn tiền và đảo khoản ghi nhầm là ba quyền khác nhau.
- **Ghi tay nhầm thì đảo, không sửa** (`/payments/{payment_id}/reverse`, quyền `orders.payments.reverse`, bắt buộc ghi lý do): thêm một dòng `reversal` trỏ về dòng sai, dòng sai giữ nguyên, lịch sử đơn ghi ai đảo và vì sao; rồi ghi lại số đúng bằng khoá mới. Đảo được cả khoản thu lẫn khoản hoàn ghi tay, mỗi dòng một lần (gọi lại thì nhận dòng đảo cũ). Không đảo được: khoản cổng báo, dòng ghi tay mà cổng đã báo đúng lần chuyển đó (`confirmed`, tiền có thật), khoản thu đã hoàn một phần (đảo khoản hoàn trước). Đơn chưa giao mà hết tiền thì trở lại chờ trả, có hạn như đơn mới; đang chuẩn bị hàng thì không tự huỷ, cửa hàng quyết; đã giao thì thành còn nợ. Số giao dịch của dòng đã đảo được dùng lại; khoá của nó thì không. Người mua không thấy dòng sai và dòng đảo.
- Trả hàng: người mua xin (có hạn theo lý do) → cửa hàng duyệt / từ chối kèm lý do → nhận hàng, đếm, chọn cái nào bán lại được → tiền phải hoàn. Hàng đã tới tay thì nhận luôn được, không bắt duyệt trước. Hàng sai cam kết: 30 ngày từ lúc đơn được ghi là đã giao, cửa hàng không tắt được. Đổi ý: theo `return_days` đã hứa trên đơn, mặc
  định 0 (luật không cho quyền này). Nhân viên nhập hộ thì không bị hạn. Luật không nêu hạn cho hàng sai cam kết: 30 ngày là lựa chọn, bằng hạn của thông tin sai.

### Quyền

Theo nút BÁN của đơn: `orders.read` (dữ liệu cá nhân, ghi nhật ký đọc), `orders.write`, `orders.fulfil`, `orders.deliveries.backdate`, `orders.cancel`, `orders.discount`, `orders.payments.write`, `orders.payments.reverse`, `orders.refund`, `orders.returns.manage`, `orders.export`, `orders.manage`. Lệnh ghi trả về trạng thái đơn, không kèm dữ liệu cá nhân: người
giao hàng không cần `orders.read`. Người mua không cần permission nào: `/orders/me…` chỉ nhận chính phiên của họ, `/orders/guest/…` cần số và mã. Huỷ đơn và hoàn tiền do agent ra lệnh thì chờ người duyệt.

### Dữ liệu cá nhân

- Yêu cầu xoá, ba bước: đơn đã đóng thì bỏ ngay email, số điện thoại, mọi ghi chú (cả của nhân viên trong lịch sử, khoản tiền), liên kết tài khoản, mã mở đơn (đơn đang làm thì làm khi nó đóng); tên và địa chỉ giữ đủ 3 năm (dữ liệu hợp đồng); không ai yêu cầu thì mọi thứ riêng tư tự bỏ sau hạn giữ chứng từ 10 năm (tính dư một năm vì luật đếm từ cuối năm kế toán). Con
  số, dòng hàng, tỉnh không bao giờ đổi. Bản xuất nói trước phần nào còn giữ và vì sao.
- Giới hạn: ghi chú viết SAU khi đơn đã xoá dữ liệu cá nhân thì ở lại tới hết hạn giữ hợp đồng (3 năm từ lúc đặt), yêu cầu xoá lại cũng không bỏ sớm hơn. Đáng để ý nhất là lý do đảo khoản tiền ghi nhầm, vì bắt buộc phải viết: đừng ghi tên, số điện thoại của người mua ở đó.
- `customers` gộp hai hồ sơ thì đơn chuyển sang hồ sơ ở lại, để lọc, xuất, xoá theo khách không sót. Gộp hồ sơ ở khách thuê khác, hay lúc module bị tắt, thì event không tới: sau mỗi lần gộp khách thuê và khi module chạy lại, `orders.points_catch_up` hỏi lại mọi khách đang có đơn.
- Đơn đã bỏ dữ liệu người mua theo yêu cầu vẫn trả lời `customers` về điểm (theo ID đơn): điểm của hội viên vẫn phải về đúng khi trả hàng.
- **Đơn nhân viên nhập trước khi hồ sơ khách nối với tài khoản chỉ mang ID hồ sơ.** Người đó xoá tài khoản, hay đòi xoá dữ liệu, thì `customers` xoá hồ sơ và báo `customers.customer_deleted` với `erased: true`; `orders` làm ba bước ở trên cho mọi đơn của hồ sơ đó. Cửa hàng tự xoá một hồ sơ (`erased: false`) thì đơn còn nguyên: đó không phải là yêu cầu của người mua. Event đó mang cả ID các hồ sơ từng gộp vào nó (`merged_ids`), vì tin gộp có thể tới `orders` sau tin xoá, khi đơn còn mang ID cũ. Giới hạn: module `orders` đang tắt lúc đó thì không nhận được tin này, và hồ sơ đã xoá từ trước bản này không được dọn lại; hai trường hợp đó đơn tự bỏ dữ liệu cá nhân khi hết hạn giữ.
- Email, số trên đơn của MỘT TÀI KHOẢN do chủ tài khoản gõ: người nêu địa chỉ đó chỉ được biết có mấy đơn nhắc tới nó, không nhận nội dung; yêu cầu xoá thì gỡ đúng địa chỉ đó khỏi các đơn đã đóng. Giới hạn: đơn của người khác còn đang làm lúc yêu cầu thì giữ số người nhận tới khi đóng, và không tự gỡ sau đó; yêu cầu lại là gỡ. Luật này còn nguyên sau khi tài khoản bị xoá (`by_account`).
- Event, thông báo không mang tên, liên hệ, địa chỉ, ghi chú: chỉ ID, số đơn, trạng thái, số tiền.

### Sáu thứ, và vì sao

- **MCP:** mọi endpoint của nhân viên, trừ xuất file (cả danh sách người mua trong lịch sử của agent là bản sao không lệnh xoá nào chạm tới). Phần của người mua không có tool: chỉ phiên của chính họ được vào.
- **AI:** không trường nào được quét. Chữ trong đơn là dữ liệu cá nhân của một người, chỉ người đó và cửa hàng đọc.
- **Nhập file: không cần.** Đơn là chứng từ, ra đời từ một lần bán có giữ hàng và tính thuế; đơn cũ của hệ thống khác là việc chuyển dữ liệu, không phải nhập đơn.
- **Tìm kiếm chung:** theo số đơn gõ đủ, hay đúng một email / số điện thoại gõ trọn. Tìm theo tên thì ô chung sẽ đọc dữ liệu cá nhân mỗi lần ai gõ một cái tên.
- **Số liệu:** đơn chờ trả lời; doanh số hôm nay và 7 ngày = tổng tiền đơn đặt trong khoảng, đã gồm thuế, trừ đơn huỷ, không trừ hàng trả. Doanh thu sổ sách là việc của `finance`.

### Tách, gộp khách, giao diện cần có

- Đơn đi theo nút bán cùng dòng, tiền, lịch sử, trả hàng. Giỏ không đi theo. Bộ đếm số đơn chép sang. Hàng đang giữ đi theo KHO: khách mới hỏi lại kho cho mọi đơn đang giữ hàng, kho, một phần của kho hay mặt hàng ở lại thì đơn báo thiếu và vẫn huỷ, hoàn tiền được; gộp về thì đơn đang thiếu tự thử giữ lại; phần kho cũ đang giữ tự về sau nhiều nhất 30 ngày.
- Tài khoản của người mua thường ở lại khách cũ. Bước kế tiếp của đơn (nhận, giao, huỷ…) gửi thư có mã mở đơn tới email trên đơn, từ đó mở như đơn của khách vãng lai. Giới hạn: từ lúc tách tới bước đó, hay khi đơn không có email, họ phải nhờ cửa hàng. Ở khách mới, từ khi thư có mã được gửi thì người giữ email đó được xuất, xoá cả đơn như khách vãng lai; trước đó, và luôn luôn với số điện thoại, chỉ gỡ đúng địa chỉ được nêu, ghi chú ở lại tới hạn tự xoá. Chiều ngược, kho đi mà đơn ở lại: khách cũ không được báo, đơn hiện thiếu khi bấm giao hay ở lượt gia hạn trong vòng một tuần.
- Hai khách từng dùng cùng cổng thanh toán có thể trùng số giao dịch, cùng người mua trùng khoá đặt hàng: gộp vẫn được (`dedupe_space`; khoá đặt mang ID khách thuê).
- Trang phải có: `/orders` (nhận `status`, `org_id`), `/orders/{id}`, `/orders/returns/{id}` cho nhân viên; `/account/orders/{id}` cho người mua. Màn `orders.orders`. Trang xem đơn của khách vãng lai khai ở cài đặt `orders.link.guest_order`; chưa khai thì thư ghi số đơn và mã.
- Website phải hiện trước khi đặt (Luật TMĐT Điều 12): mọi dòng tiền, cách và phí giao, cách trả tiền, `answer_hours`, `payment_hours`, `return_days`, `statements`; và nói rõ "đã nhận đơn" chưa phải "đã chấp nhận".

### Căn cứ pháp lý (do AI rà 26/12/2026)

[G] bản gốc đã đọc, [C] bản chép. Con số nằm ở `law.rs` với ngày hiệu lực.

| Văn bản, điều (hiệu lực) | Nội dung | Ở module |
| --- | --- | --- |
| Luật TMĐT 122/2025/QH15 Điều 12 khoản 1, 2 (01/7/2026) [G] | Trước khi đặt phải hiện hàng, số lượng, giao, chi tiết tiền, cách trả tiền; người mua sửa được và thể hiện đồng ý | `POST /checkout/quote` trả đủ; đặt phải gửi lại đúng tổng đã thấy |
| Luật TMĐT Điều 12 khoản 3; Luật 19/2023/QH15 Điều 38 khoản 1 điểm c [G] | Sau khi đặt xem lại được | `/orders/me`; khách vãng lai mở bằng mã (suy luận) |
| Bộ luật Dân sự 91/2015/QH13 Điều 391–394, 400 [G]; NĐ 52/2013 hết hiệu lực 01/7/2026 | Im lặng không phải chấp nhận; không nêu hạn trả lời thì "thời hạn hợp lý" | Tách "đã nhận đơn" và "đã chấp nhận" (`confirmed_at`); quá `answer_hours` thì đơn tự huỷ |
| Luật 19/2023/QH15 Điều 37 khoản 1, Điều 38 khoản 3 (01/7/2024) [G] | Thông tin sai / thiếu: chấm dứt trong 30 ngày từ lúc giao kết. Không có quyền đổi ý thường | Lý do `wrong_information`, đếm từ lúc xác nhận; đổi ý theo `return_days` |
| Luật 19/2023/QH15 Điều 38 khoản 4; Bộ luật Dân sự Điều 357, 468 [G] | Hoàn trong 30 ngày; trễ phải trả lãi | `refund_since`, `refund_by`, bộ lọc `refund_waiting`. Lãi trễ: cửa hàng tự tính |
| Luật TMĐT Điều 16 khoản 2 điểm d; Luật 19/2023 Điều 10 khoản 1 điểm đ, e [G] | Phải nhận lại hàng không đúng cam kết | Các lý do lỗi bên bán không tắt được |
| Luật 19/2023 Điều 25 khoản 3, 6; Luật Giá Điều 29 khoản 3 [G] | Không đổi giá lúc giao, không thu cao hơn niêm yết | Tổng khoá lúc đặt, chỉ giảm được |
| Luật 48/2024/QH15 Điều 8 khoản 1 điểm a; NĐ 254/2026/NĐ-CP Điều 9 khoản 1 (01/7/2026) [G] | Thuế của hàng hoá phát sinh lúc chuyển giao cho người mua, bất kể đã thu tiền. "Chuyển giao" là lúc khách nhận: suy luận | Chốt thuế ở bước `deliver` |
| TT 91/2026/TT-BTC Điều 10 khoản 5 điểm c.1 [G]; Công văn 2121/TCT-CS [C] | Hàng trả lại: điều chỉnh theo đúng lần bán, giữ mức cũ | Hoàn theo số thuế đã lưu |
| Luật TMĐT Điều 16 khoản 2 điểm b, c [G] | Dữ liệu hợp đồng truy cập được ít nhất 3 năm | Tên, địa chỉ giữ 3 năm kể cả khi có yêu cầu xoá; áp cho mọi khách thuê |
| Luật Kế toán 88/2015/QH13 Điều 41; NĐ 174/2016/NĐ-CP Điều 13 [G] | Chứng từ ghi sổ giữ 10 năm từ cuối năm kế toán | Tự bỏ dữ liệu cá nhân sau 11 năm; con số giữ mãi |
| Luật 91/2025/QH15 Điều 14 khoản 2, 5, Điều 19 (01/01/2026) [G] | Được không xoá phần luật buộc giữ, phải báo | Ba bước ở trên, bản xuất nói phần còn giữ |
| NĐ 52/2024/NĐ-CP Điều 8 khoản 7 (01/7/2024) [G] | Cấm trung gian thanh toán không phép | Chỉ ghi kết quả; cổng là đối tác có giấy phép |
| TT 18/2024/TT-NHNN Điều 17 khoản 4; NĐ 356/2025/NĐ-CP Điều 4 [G] | Bảo mật thông tin thẻ; là dữ liệu nhạy cảm | Không nhận, không lưu |
| Luật 44/2019/QH14 Điều 16 khoản 4; NĐ 24/2020/NĐ-CP Điều 6 [G] | Rượu, bia bán trên mạng: người mua khai tên, tuổi, địa chỉ cư trú; không tiền mặt | Tên bắt buộc khi đặt, xác nhận tuổi; hàng mang `age_declaration` thì địa chỉ bắt buộc cả khi tự đến nhận (số điện thoại thì không: luật không đòi), giữ trên đơn, không gửi cho bên giao hàng. Đơn website, hay đơn nhân viên nhập để GIAO, có hàng mang `no_cash` thì không chọn được `cod`, và nhân viên không ghi thu tiền mặt được (`orders.cash_not_allowed`; cờ ghi lên đơn lúc đặt, m0002). Đơn nhân viên TỰ TAY nhập (phiên đăng nhập, không phải API key hay AI) cho khách lấy tại cửa hàng là bán tại chỗ nên không bị cả hai (suy luận); đơn tự đến lấy thì không gửi qua bên giao hàng được (`orders.nothing_to_deliver`). Đơn đặt trước m0002 giữ như cũ. Hoàn tiền mặt thì được. Do AI rà 27/12/2026 |
| NĐ 444/2026/NĐ-CP Điều 52, 53, 65, 66 (01/02/2027) [G] | Mức phạt cho các dòng trên | Các dòng trên cửa hàng không tắt được |

Nguồn: Công báo và chinhphu.vn (các bản hợp nhất 187, 180, 154/2026/VBHN-LQ-VPQH, 114/VBHN-VPQH, 123/2026/VBHN-NĐ-NHNN; bản ký NĐ 254, 444/2026, TT 91/2026). **Tra lại:** đầu 01/2027 (hướng dẫn chuyển 8% sang 10%), 01/02/2027 (NĐ 444), 01/3/2027 (Luật 62/2026 sửa Luật Kế toán), 01/7/2027 (Luật 27/2026).

### Phần 2

Giao một phần và nhiều kiện (mỗi kiện một mốc thuế); hàng số (giao file sau khi trả tiền); đổi hàng; thông tin xuất hoá đơn; lưu phiên bản chính sách cửa hàng mà người mua đã đồng ý; đặt cọc; lúc rời cửa hàng thật khi bấm muộn; nhân viên nhánh thấy cách giao của nút trên khi nhập đơn; đơn tại quầy.

## Module `promotions`

Do phiên thiết kế `promotions` chốt 26/12/2026.

### Ranh giới

| Thuộc `promotions` | Thuộc module khác |
| --- | --- |
| Chương trình khuyến mại, mã giảm giá, điều kiện, giới hạn lượt và ngân sách, sổ lượt dùng, hạn mức của luật, thông tin luật buộc công khai, giá sau khuyến mại của một món | Giá bán, giá tạm thời của hàng, danh mục, thương hiệu, nhóm hàng theo luật: `catalog`. Giá vốn: `inventory` (nếu có). Nhóm khách: `customers`. Thuế, tổng tiền, bản chép trong đơn, giảm tay: `orders`. Làm tròn, chia tiền: `modules-money` |

- Cắm vào `orders` qua `provide::<dyn orders::api::Discounts>`. `orders` không biết gì về chương trình; module này không bao giờ sửa đơn.
- `catalog` cũng giảm giá được (giá tạm thời). Khác nhau: giá tạm thời là GIÁ của hàng, ai xem cũng thấy, không điều kiện; khuyến mại có điều kiện, có giới hạn, hiện thành một dòng riêng trong đơn. Hai thứ dùng cùng lúc thì hạn mức của luật tính chung.

### Tính tiền

- **Thứ tự:** chương trình trên dòng / nhóm hàng → trên cả đơn → phí giao. Trong một bước: `priority` nhỏ trước, rồi chương trình lập trước. Mỗi khoản tính trên số CÒN LẠI sau khoản trước.
- **Trên dòng hay trên cả đơn** suy ra từ chương trình: có `include`, hay là loại mỗi món / mua X tặng Y / giá theo số lượng thì là trên dòng.
- **Làm tròn:** phần trăm tính trên tổng các dòng được áp dụng, nửa thì lên, chia xuống dòng theo số dư lớn nhất (`modules_money::Policy::total`). Các trần làm tròn XUỐNG: không vượt dù một đồng.
- **Kết quả xác định:** dòng hàng xếp theo ID biến thể trước khi tính nên thứ tự bỏ vào giỏ không đổi gì; bằng nhau thì chương trình lập trước thắng. Test 4.000 giỏ và bộ chương trình ngẫu nhiên soát mọi tính chất ở đây.
- **Loại trừ nhau, chỉ giữa các khoản trên tiền hàng:** cùng `exclusion_group` thì một khoản; số mã giảm tiền hàng mỗi đơn mặc định 1 (cài đặt của nút, 0–10); `exclusive` thì đứng một mình. Lấy bộ mà người mua được giảm nhiều nhất, tính trên số giảm thật khi xếp chồng. Giỏ có chừng chục chương trình cùng dùng được thì xét hết mọi bộ được phép (12 chương trình trên 36 dòng, 10 trên hơn 200 dòng; trang giá xét 100 món một lần thì chừng 8 chương trình mỗi món): kết quả đúng là bộ giảm TIỀN HÀNG nhiều nhất, thêm một khuyến mại không bao giờ làm ai được giảm tiền hàng ít hơn. Nhiều hơn thì tìm gần đúng, có trần công, và có thể không ra bộ lợi nhất.
- **Phí giao đứng riêng:** tính trên hàng còn phải trả tiền (hàng đã về 0 đồng không làm ra miễn phí giao); mỗi đơn nhiều nhất một khoản, luôn đi cùng các khoản trên tiền hàng; khai `exclusive`, `exclusion_group` cho loại này là lỗi. Vì: phí chỉ biết sau khi tiền hàng đã chốt, nên không so hai bên được; để "không dùng chung" chặn cả phí giao thì một khoản bớt 1.000 đ làm
  người mua mất 30.000 đ. Cửa hàng không cho đi cùng thì chọn hàng, giá trị đơn tối thiểu cho chương trình phí giao.
  Quà và giảm phí giao dùng chung một hạn mức của luật mà tiền hàng xét trước, nên một món quà nhỏ có thể lấy mất chỗ của một khoản miễn phí giao lớn hơn.
- **Trần**, theo thứ tự: của chương trình (`max_discount_minor`) → của cả đơn (`max_percent` của nút, trên tiền hàng) → của luật, áp cuối trên từng dòng.
- **Giá trị đơn tối thiểu, số lượng tối thiểu** đo trên các dòng ĐƯỢC áp dụng, trước mọi khuyến mại: khoản này không làm khoản kia hụt điều kiện.
- **Mua X tặng Y:** món rẻ nhất theo GIÁ MỌI NGƯỜI ĐANG TRẢ của cả giỏ được giảm (không theo giá riêng của hạng, cũng không theo giá còn lại sau khoản khác: giá trị quà theo luật cũng đo bằng giá đó), nên thêm một món rẻ hơn vào giỏ thì món đó thành món được tặng, và website phải hiện món nào đang được tặng. Món không phải trả đồng nào không là hàng mua, cũng không chiếm chỗ của quà. Với ưu đãi chỉ giảm một phần ("món thứ hai nửa giá"), món đang giảm sẵn tới hạn mức của luật được bỏ qua, lấy món kế; món đang giảm sẵn GẦN tới hạn mức thì vẫn được chọn và chỉ được giảm nốt phần còn lại; hàng phải mua là những món đắt nhất trong số còn lại, nên không món nào vừa là hàng mua vừa là quà. Tính trên hai sổ tách hẳn: khoản giảm trừ vào ĐÚNG món được giảm (hạn mức của luật đo ở đây), xong hết mới chia tiền của nó xuống cả bộ (hàng mua và hàng tặng) như
  combo. Trả lại món nào thì hoàn đúng phần món đó: không ai trả hàng mua, lấy lại đủ tiền mà giữ quà; hàng ngoài bộ không mang đồng nào, nên thuế và tiền hoàn của nó không đổi. Món đã được tặng hẳn không còn là hàng mua: không làm ra quà khác, không tính vào hạn mức miễn phí giao. Ngược lại, món mà một chương trình trước đòi phải MUA thì không chương trình nào sau đó tặng đi được: không thì người ta giữ quà mà không mua gì. Quà là hàng khác
  (`gifts`) thì người mua tự bỏ vào giỏ; thiếu thì câu trả lời nói `gift_missing`. "Giảm 50% món thứ hai" là giảm GIÁ của món đó, không phải quà; quà bị một trần nào đó hạ xuống, chỉ còn tặng một phần, cũng vậy.
- **Hai món cùng biến thể là hai vật như nhau**, chỉ có một giá chung: trong một dòng, hạn mức giảm giá xét trên cả dòng (tiền còn lại không dưới nửa giá những món phải trả tiền), không xét từng món. "Món thứ hai nửa giá" rồi thêm 30% cho cả đơn vì vậy vẫn được giảm thêm khi hai món cùng loại, còn hai món khác loại thì món nửa giá đã chạm hạn mức.
- **Giảm một số tiền** mà một dòng đã chạm hạn mức của luật thì phần còn thiếu dồn sang dòng còn chỗ; giảm phần trăm thì không.
- **Các chương trình khai với luật khác nhau** (một cái hạn mức 50%, một cái 100%) thì cái nào đứng trước có thể đổi kết quả: cái chặt đứng sau có thể không còn chỗ. Không thứ tự nào làm vượt hạn mức; cửa hàng đặt `priority` nếu muốn khác.
- **Ngân sách:** còn ít hơn số phải giảm (tính khi đã đứng sau các khoản trước) thì chương trình không áp dụng cho đơn đó, không cho nửa vời: giá đã hiện không được nhỏ giọt. Dùng tới 95%, hay còn ít hơn một đơn trung bình, thì coi như hết và báo cửa hàng.
- **Hàng giá sỉ** (giá từ bảng giá của nhóm) không được giảm thêm, trừ khi chương trình bật `with_price_lists`. **Giá của HẠNG không phải giá sỉ:** nó là phần thưởng của khách thường xuyên, nên họ được giảm thêm như mọi người, trừ vào giá hạng. Không vậy thì khách có hạng trả đắt hơn khách thường đúng lúc có khuyến mại.
  Giá trị đơn tối thiểu đo trên giá mọi người trả, để giá rẻ hơn không làm họ hụt điều kiện. Phần rẻ hơn của giá hạng vẫn tính vào hạn mức giảm của luật.
- **Trả hàng không trả lại lượt**, và số liệu của chương trình là của lúc đặt: chương trình đã cho rồi. Chỉ đơn huỷ, tự hết hạn, hay không đặt được mới trả lượt.

### Lượt dùng

- Sổ có hai bảng vì khi tách khách chúng đi hai đường: `promotions_use` (một đơn, một chương trình) đi theo CHƯƠNG TRÌNH và là chỗ đếm; `promotions_order` (một đơn một dòng, khoá chính là ID đơn) đi theo ĐƠN và là chỗ chống làm hai lần.
- `take` khoá dòng chương trình rồi mới đọc số đếm, nên không bao giờ quá giới hạn dù bao nhiêu đơn cùng lúc; hết thì trả `promotions.offer_changed`, đơn không thành và người mua xem lại giá. Trả lượt trước khi lấy để lại dấu, lệnh lấy tới sau bị từ chối.
- Không tin thứ tự event: event của `orders` chỉ là lời nhắc đi hỏi đơn đang ở đâu. Job mỗi giờ trả lượt của lần đặt đã bỏ quá một giờ; lượt đầu ngày khớp mọi lượt đang giữ với đơn của nó.
- **Một người mua** nhận ra bằng hồ sơ khách HAY tài khoản. Khách vãng lai không đếm được nên không được chương trình có giới hạn mỗi người hay "đơn đầu tiên" (`sign_in`). Một người lập nhiều tài khoản thì chương trình không biết: dùng thêm giới hạn tổng.
- Thứ tự khoá: đơn → chương trình theo ID → cây tổ chức → người mua (chỉ với "đơn đầu tiên") → mã theo ID → dòng con.
- **"Đơn đầu tiên" chỉ một đơn được**, kể cả khi có nhiều chương trình như vậy và người đó gửi nhiều đơn cùng lúc: lệnh lấy lượt khoá người mua rồi từ chối nếu họ đang có lượt "đơn đầu tiên" ở đơn khác chưa huỷ. Lúc xem giá hỏi cùng một câu, nên người đang có lượt như vậy không thấy ưu đãi mà mua giá thường. Một đơn thường và một đơn có ưu đãi này gửi cùng lúc thì cả hai cùng thành.

### Mã giảm giá

- Chuẩn hoá: chữ hoa, bỏ khoảng trắng và gạch ngang; 3–40 chữ cái không dấu và chữ số; duy nhất trong cả khách thuê (kể cả giữa các chi nhánh: người đặt trùng biết mã đã có người dùng, không biết của ai).
- Mã sinh hàng loạt: 32 ký tự không nhầm lẫn, 10–20 ký tự ngẫu nhiên từ hệ điều hành (mặc định 12, tức 60 bit), chạy nền, gọi lại cùng `key` không sinh thêm. Tối đa 100.000 mã một lần, 1.000.000 mã một chương trình.
- **Không lộ mã nào tồn tại:** mọi lý do riêng là cùng một câu `not_usable`. Hai ngoại lệ: mã đúng nhưng thua khoản khác (`not_combined`, `no_delivery_fee`), và chương trình vốn hiện công khai (`listed`) thì nói lý do thật.
- **Giới hạn dò:** 20 mã sai KHÁC NHAU mỗi giờ cho một tài khoản (gõ ở website, nhập đơn hộ, thử giỏ đều đếm chung), một địa chỉ mạng, hay một giỏ sau API key của máy chủ website; phần mềm bán hàng dùng API key 1.000 (tính theo tài khoản có key). API key của một tài khoản đếm riêng với chính người đó, và website đếm riêng với các quầy: người quản lý gõ nhầm, hay ai đó dò mã ở website, không làm quầy nào dừng lại. Máy chủ website còn một trần chung 20.000 cho mỗi tài khoản có API key (thêm key không thêm lần gõ nào); đầy thì mỗi giỏ chỉ còn được sai một lần mỗi giờ, còn mã đúng ngay lần đầu vẫn dùng được. Vậy qua một website nhiều nhất là 20.000 mã mỗi giờ, cộng một mã cho mỗi giỏ đang có: mã tự đặt ngắn thì nên có giới hạn lượt. Mã bị từ chối ở bước tiền hàng thì không được hỏi lại ở bước phí giao. Chỉ đếm mã sai, sau khi xét và trước khi trả lời, nên bốn mươi người cùng mạng gõ mã đúng không khoá ai, và một kẻ dò không khoá cả
  website. Mỗi người chỉ được xét 60 mã cùng một lúc, nên bắn cả nghìn lệnh cùng lúc cũng chỉ biết thêm chừng đó. Quá mức thì mã đúng cũng bị từ chối như mã sai, và mã gõ lúc bị khoá không được xét. Nhập thử file không nói mã nào của chỗ khác đã có; nhập thật thì có, vì mã
  phải duy nhất: người có quyền thêm mã biết được mã nào đã bị đặt.
- **Gõ nhiều mã của một chương trình:** dùng mã đầu tiên còn dùng được. Lý do thật chỉ nói cho mã mà website tự đưa ra; mã riêng thì trả lời như mã không có.
- **Bỏ một mã** (`DELETE`) là vĩnh viễn: chữ của nó trống cho chương trình khác. Đã có đơn dùng thì dòng ở lại không còn chữ, để lượt vẫn đếm và trả được.
- Mã lưu nguyên chữ (cửa hàng phải in, gửi, tra lại) nên đọc mã cần quyền riêng `promotions.codes.read`; `orders` cũng không hiện mã của đơn cho nhân viên (chỉ `with_code`), vì đơn huỷ thì mã lại dùng được; không có trong event, log, job, địa chỉ request, ô tìm kiếm chung.

### Ai làm gì

- Quyền theo nút của CHƯƠNG TRÌNH: `promotions.read`, `.write` (soạn), `.publish` (bật tắt, khai với pháp luật), `.codes.read`, `.codes.manage`, `.manage` (mức giảm tối đa, số mã, thương nhân).
- Đang bật thì không sửa được, phải tạm dừng: người mua đang thấy nó. Đã từng bật thì không xoá được. Dừng khi đang chạy phải nêu lý do và lý do được giữ.
- **Cửa hàng tự tắt cho mình** (`PUT /promotions/units/{org_id}/programs/{id}`): quyền xét ở nút của cửa hàng; nút gần nơi bán nhất quyết. Vì vậy người có `promotions.read` ở một nút thấy tên, mức giảm và thời hạn của chương trình ở nút trên đang chạy tới nút đó, không thấy ngân sách hay số liệu.
- AI agent bật chương trình, bật tắt ở một nút, đổi mức giảm tối đa, thêm, sửa, bỏ, sinh mã: chờ người duyệt. Nhập mã từ file thì agent không được làm, vì tool nhập file của core không có bước duyệt. Lời khai với pháp luật: chỉ một người đang đăng nhập; sửa nội dung chương trình thì lời khai và ngày thông báo bị xoá, phải khai lại.
- **Gói của khách không có `promotions`:** đơn mới không được giảm, mã nào cũng bị từ chối; đơn đang đặt dở vẫn xong. Vì: cửa hàng lúc đó không mở được trang nào để dừng. `orders` là bên hỏi gói (mục Module `orders`, "Chỗ cắm"); module này không kiểm lại.

### Sáu thứ, và vì sao

- **MCP:** mọi endpoint của nhân viên có tool cùng tên. Phần công khai không có tool: nhân viên có `list_programs`, `evaluate_basket` nói nhiều hơn.
- **AI:** quét tên và thể lệ hiện cho người mua; chỉ ra ngoài khi chương trình đang công khai, tức là đã bật VÀ đã tới ngày bắt đầu. Tới ngày thì lượt quét hằng ngày xem nó.
- **Thông báo:** sắp hết hạn (trước `APP_PROMOTIONS_NOTICE_DAYS` ngày), vừa hết lượt hay gần hết ngân sách; mỗi việc một lần cho mỗi chương trình, gửi người bật tắt được nó.
- **Tìm kiếm chung:** chương trình theo tên. **Không** có mã: chữ gõ ở ô chung nằm trong địa chỉ request, tức là trong nhật ký truy cập. Tra mã ở `POST /promotions/codes/search`.
- **Nhập file:** mã. Chương trình thì không: vài cái một, có điều kiện lồng nhau, và phải qua phép kiểm luật trước khi bật.
- **Số liệu:** 7 ngày qua có mấy đơn dùng khuyến mại, giảm bao nhiêu, doanh thu các đơn đó; theo nút BÁN.

### Luật: đã cài gì (do AI rà 26/12/2026)

Hạn mức, trường hợp vượt, đợt tập trung, hàng cấm, thủ tục nằm ở `law/vn.json` với ngày hiệu lực; đổi luật là đổi dữ liệu và phát hành. [G] bản gốc đã đọc.

| Văn bản, điều (hiệu lực) | Nội dung | Ở module |
| --- | --- | --- |
| TT 39/2025/TT-BCT Điều 4 khoản 1 (01/7/2025) [G] | Giảm giá không quá 50% giá ngay trước thời gian khuyến mại | Trần trên từng dòng lúc tính, cộng cả giá tạm thời của `catalog`; và chặn lúc bật khi phần trăm đã biết là vượt. "Mua A thì B giảm 90%" vẫn thu tiền của B nên cũng là giảm giá: B không dưới nửa giá |
| TT 39/2025 Điều 3 khoản 1, 2 [G] | Quà không quá 50% giá một đơn vị hàng được khuyến mại, và không quá 50% tổng giá trị hàng | Trần trên đúng những món phải MUA để có quà, không phải mọi món cùng loại trong giỏ; quà của nhiều chương trình trên cùng món cộng lại. Mua 1 tặng 1 vì vậy không bật được, mua 2 tặng 1 thì vừa đúng |
| TT 39/2025 Điều 3 khoản 4, 5, Điều 4 khoản 2 [G]; QĐ 2210/QĐ-BCT 10/9/2026 [G] | Khuyến mại tập trung: tới 100%. Gồm chương trình do cơ quan nhà nước quyết định, 30 ngày trước Tết, ngày lễ. 11/11, 12/12, Black Friday KHÔNG phải | Khai `concentrated_period` (mọi ngày chạy phải nằm trong đợt có tên trong gói; có ngày ở ngoài thì không bật được, trừ khi mức giảm biết trước là vẫn trong hạn mức thường) hay `official_program` (ghi số quyết định) |
| TT 39/2025 Điều 4 khoản 3 [G] | Bình ổn giá, thực phẩm tươi sống, phá sản / giải thể / đổi địa điểm: không có hạn mức giảm giá | Ba lời khai tương ứng, có ghi văn bản khi cần |
| TT 39/2025 Điều 3 khoản 3 [G] | Giá trị quà: giá mua vào, giá thành, hay giá thị trường lúc công bố | Tính theo giá đang bán của món quà, trước các khuyến mại ở đây. Người mua có giá riêng của hạng hội viên thì vẫn tính theo giá mọi người đang trả. Quà mua vào rẻ hơn thì lời khai `gift_at_cost`, ghi chứng từ. Kho có trong gói thì giá vốn được đối chiếu (mục "Quà theo giá vốn" ở dưới). Quà khai như vậy vẫn không cộng với quà khác, xét theo DÒNG hàng: dòng nào đã mang quà khác thì không tính vào điều kiện (giá trị, số lượng tối thiểu) của một quà hay một khoản miễn phí giao khai như vậy; và khi nó đã áp dụng thì mọi dòng của nó không mang thêm quà nào |
| NĐ 81/2018/NĐ-CP Điều 5; Luật Thương mại Điều 100 [G] | Cấm khuyến mại rượu mọi độ cồn, bia từ 15 độ, thuốc lá, sữa thay thế sữa mẹ, thuốc kê đơn, xổ số, khám chữa bệnh và giáo dục của cơ sở công lập, hàng cấm hay chưa được phép lưu hành | Theo nhóm hàng của `catalog` và lời khai của cửa hàng (mục "Hàng cấm khuyến mại" ở dưới): không bao giờ được giảm, tặng, tính vào điều kiện; combo có một món như vậy cũng thế |
| NĐ 81/2018 Điều 17, 21 sửa bởi NĐ 239/2026/NĐ-CP (26/6/2026) [G] | Giảm giá, tặng kèm, phiếu mua hàng: không phải thông báo, đăng ký, báo cáo. Bỏ giới hạn 120 ngày mỗi năm | Không đòi gì; vẫn có chỗ ghi ngày và số thông báo, và file `promotions.programs` đủ số liệu cho hồ sơ nếu luật đổi lại |
| NĐ 81/2018 Điều 22 [G] | Không dừng trước hạn đã công bố, trừ bất khả kháng, hết số lượng đã công bố, cơ quan nhà nước yêu cầu | Dừng phải nêu lý do, giữ lại; nhắc công bố khi có giới hạn lượt hay ngân sách. Không cản: đặt nhầm giá thì phải dừng được ngay |
| Luật Thương mại 36/2005/QH11 Điều 97 [G] | Công khai tên, địa chỉ, điện thoại thương nhân, địa bàn, thời gian, điều kiện | Chưa khai đủ thì không bật được; `GET /promotions/public/programs` trả đủ |
| Luật TMĐT 122/2025/QH15 Điều 12 (01/7/2026) [G] | Trước khi đặt phải hiện khuyến mại | `orders` trả từng khoản kèm giải thích trong bản xem trước |
| Luật Cạnh tranh Điều 45 khoản 6 điểm c, bản từ 01/7/2027 [G] | Số lượng còn lại, giờ đếm ngược phải đúng sự thật | `uses_left` là số thật, cũ nhất 30 giây |
| NĐ 98/2020/NĐ-CP Điều 33; NĐ 444/2026/NĐ-CP Điều 30 (01/02/2027) [G] | Mức phạt | Vượt hạn mức mặc định chặn; đổi sang cảnh báo là cài đặt của máy chủ, cửa hàng không tự đổi được. Chế độ cảnh báo không nói gì về quà khai giá vốn: giá trị của nó là lời cửa hàng khai |

Cách hiểu đã chọn, vì văn bản không nói thẳng:

- **Mã giảm giá, giảm trên cả đơn, giá theo số lượng** là "bán với giá thấp hơn": phân bổ xuống dòng rồi so từng dòng.
- **Miễn, giảm phí giao** là tặng dịch vụ kèm mua hàng: không quá 50% giá hàng được khuyến mại, cộng với quà khác.
- **Thuốc không kê đơn** cũng chặn: Điều 5 đã bỏ nhưng nghị định xử phạt vẫn phạt.
- "Giá ngay trước khuyến mại" là giá LÂU DÀI mà chính người mua này phải trả ở nơi bán đó nếu không có giá tạm thời nào (`catalog::api::ListPrice::regular_minor`), hay giá đã thu thật trước đợt nếu cao hơn. Không lấy giá gạch: nó để hiện, và vắng mặt trong nhiều trường hợp.
- **Giảm giá cùng với quà:** hai hạn mức riêng, và tặng trước hay giảm trước cũng ra một số. Tiền còn lại của cả bộ không bao giờ dưới nửa giá của những món phải trả tiền.
- **Giảm một phần phí giao** vẫn là quà như miễn hẳn, dù "giảm 90% cho món B" thì là giảm giá: phí giao là khoản đi kèm việc mua hàng, giảm một phần không thể bị coi nặng hơn miễn hẳn.

#### Quà theo giá vốn (do AI rà 28/12/2026)

Căn cứ: TT 39/2025/TT-BCT Điều 3 khoản 1, 2 (quà không quá 50%) và khoản 3 (giá trị quà là số tiền cửa hàng phải trả để có nó, hay giá thị trường lúc công bố; hàng tự sản xuất, tự nhập khẩu thì giá thành, giá nhập khẩu). Đã đọc bản Công báo.

- Chỉ dùng cho chương trình khai `gift_at_cost`. Quà của chương trình khác vẫn tính theo giá đang bán, như trước: luật cho chọn một trong hai cách, và cách này không phải hỏi kho.
- Giá vốn lấy của `inventory::api` ở nút bán, cộng thuế theo thuế suất của món (cửa hàng đã trả cả thuế; làm tròn LÊN; combo lấy mức cao nhất trong các món nó chứa, món chưa xếp nhóm thuế lấy mức thông thường), so với giá đang bán rồi lấy số nhỏ hơn. Cửa hàng không được khấu trừ thuế thì đúng, được khấu trừ thì hơi cao hơn thật: chặt hơn, không lỏng hơn.
- **Trong hạn mức:** tặng hẳn. **Vượt:** quà hạ xuống như một quà không khai gì, tức theo giá đang bán; máy chủ ở chế độ cảnh báo thì vẫn tặng và ghi là vượt. Hạ theo giá bán chứ không theo giá vốn để số tiền không nói ra giá vốn. Quà có bị hạ hay không thì ai thử giỏ cũng thấy, nên biết được giá vốn nằm trên hay dưới nửa giá hàng phải mua; chương trình nhận nhiều món giá khác nhau thì khoảng đó hẹp hơn, có khi tới vài đồng. Mỗi bộ tặng nhiều món cũng vậy: giỏ lấy ít món quà hơn thì ngưỡng so khác đi. Muốn khoảng đó rộng nhất thì nêu MỘT món phải mua và mỗi bộ tặng MỘT món; không chấp nhận được thì đừng khai `gift_at_cost`.
- **Khai `gift_at_cost` cho quà cần thêm quyền `inventory.costs.read` ở nút GỐC và mọi nút dưới** (khi có kho; miễn phí giao thì không cần): giá vốn là bình quân của mọi kho mà nơi bán lấy được hàng, nên quyền ở một nhánh, hay ở riêng nút gốc (độ sâu `unit`), chưa đủ (403 `promotions.costs_of_all_units_needed`); chi nhánh nhờ người ở trụ sở khai. Ai soạn được chương trình tuỳ ý mà khai được thì thử vài giỏ là dò ra giá vốn. Sửa nội dung chương trình thì lời khai mất, nên người không có quyền không sửa rồi thử lại được.
- **Quà phải nêu từng món** (sản phẩm, biến thể), không theo danh mục, thương hiệu hay "mọi hàng" (422 `gifts_not_named`, khi có kho): chứng từ là của từng món, và món thêm vào danh mục về sau thì người khai chưa xét (do AI chọn 29/12/2026).
- **Chỉ đối chiếu lời khai đã qua hai phép xét trên** (`promotions_program.cost_compared`). Lời khai có từ khi gói chưa có `inventory`, hay từ bản trước, thì vẫn đứng một mình như lúc nó được ghi; phép kiểm chương trình nhắc `cost_not_compared` (không chặn), và người có đủ quyền ghi lại lời khai thì từ đó đối chiếu, nếu quà đã nêu từng món; quà còn nêu theo danh mục thì sửa thành từng món trước, rồi khai lại (do AI chọn 29/12/2026).
- **Lời khai đã đối chiếu thì đi theo chương trình** khi tách, gộp khách: ở khách nhận nó được so với giá vốn trong các kho ở đó. Không muốn vậy thì dừng chương trình trước khi gộp. Người sửa được combo dùng làm quà, thêm được biến thể vào sản phẩm dùng làm quà (muốn chắc thì nêu biến thể), hay đổi được giá bán của hàng phải mua, cũng làm đổi kết quả đối chiếu: chỉ giao các việc đó cho người mình tin về giá vốn khi đang chạy chương trình loại này.
- **Chưa biết giá vốn** (gói không có `inventory`, hàng không theo kho, chưa nhập lần nào): lời khai và chứng từ của cửa hàng đứng một mình, như trước khi có kho. Không chặn, vì cửa hàng khai theo hoá đơn mua vào là đúng luật; không có hoá đơn thì đừng khai.
- Con số giá vốn không ra API, log, event hay câu trả lời nào của module này. Miễn phí giao khai `gift_at_cost` thì vẫn chỉ theo lời khai: kho không biết phí trả cho hãng.

#### Hàng cấm khuyến mại (do AI rà 28/12/2026)

Căn cứ: Luật Thương mại 36/2005/QH11 Điều 100 khoản 1, 2, 4 (khoản 4 sửa bởi Luật 44/2019/QH14, từ 01/01/2020: bia từ 15 độ); NĐ 81/2018/NĐ-CP Điều 5 khoản 1, bản đã sửa bởi NĐ 239/2026/NĐ-CP (26/6/2026). Đọc ở văn bản hợp nhất đăng Công báo. Danh sách nằm ở `law/vn.json` với ngày hiệu lực từng loại: `banned` (nhóm hàng của `catalog` nói được) và `declared` (không nhóm nào nói được: `strong_beer`, `lottery`, `public_healthcare`, `public_education`, `not_allowed_on_market`).

- **Cửa hàng khai** món, biến thể, danh mục (cả cây dưới nó) hay thương hiệu nào thuộc loại đó: `restricted_goods` của `PUT /promotions/settings/{org_id}`, quyền `promotions.manage`. Đặt ở đây chứ không thêm nhóm vào gói luật của `catalog`: phần lớn các loại này chỉ khác hàng thường ở việc khuyến mại, và module tự đủ khi `catalog` chưa có nhóm.
- **Ba chỗ chặn:** soạn hay sửa chương trình nêu đích danh nó (kể cả làm quà) thì 422 `goods_not_promotable`, trước đây chỉ chặn lúc bật và cũng áp cho hàng theo nhóm của `catalog`; chương trình soạn từ trước thì không bật được; chương trình đang chạy thì từ đơn kế tiếp không giảm, không tặng, không đếm món đó. Đơn đã đặt giữ nguyên. Chương trình chưa chạy thì xét theo ngày bắt đầu.
- Nêu một danh mục hay thương hiệu có LẪN hàng cấm thì vẫn được: món cấm tự bị bỏ qua. Loại nó ra bằng `exclude` cũng được.
- **Lời khai cộng lại, không phải nút gần thắng:** nút dưới thêm được mà không gỡ được của nút trên. Nêu đích danh một danh mục con của danh mục bị khai thì không báo lỗi, nhưng không món nào trong đó được giảm. Nó cũng đi theo hàng: hàng do chi nhánh lập, bán ở nút gốc, thì lời khai của chi nhánh vẫn có hiệu lực.
- `PUT` không nhắc tới `restricted_goods` thì giữ nguyên, khác các trường kia (vắng là bỏ): giao diện viết trước trường này không vô tình gỡ một lệnh cấm. `[]` mới là gỡ. `restricted_kinds` trong câu trả lời là các loại khai được hôm nay, kèm căn cứ.
- `APP_PROMOTIONS_LAW_PACK=none`: không chặn gì.
- **Chỉ có hiệu lực trong `promotions`.** Giảm tay trên đơn, giá tạm thời của `catalog`, giá riêng của hạng hội viên và trả bằng điểm (`customers`) chỉ biết nhóm hàng của `catalog`, không biết lời khai này: với hàng đã khai, đừng đặt giá riêng cho hạng, đừng đặt giá tạm thời, đừng giảm tay.
- Khai xong thì xem lại các chương trình đang chạy: chương trình chỉ nêu đúng món vừa khai không giảm cho ai nữa nhưng vẫn hiện ở trang công khai cho tới khi dừng nó.

Giới hạn (cửa hàng phải tự lo): phải tự khai các loại ở mục trên, module không đoán từ tên hàng; hàng Nhà nước định giá có giá sàn, giá tối thiểu (NĐ 81 Điều 10 khoản 2, 3) thì đừng đưa vào chương trình, hay khai vào `exclude`; `exclude` tính cả món nằm trong combo. Bia với người CHƯA BIẾT tuổi (khách vãng lai, hồ sơ không có ngày sinh) vẫn được giảm: luật cấm với người dưới 18, mà chương trình không hỏi tuổi; không muốn vậy thì khai danh mục bia vào `exclude`. Người đã biết là chưa đủ 18 thì không chương trình nào của module này giảm hay tặng bia cho họ. Đợt giá tạm thời đặt ở `catalog` và khoản nhân viên giảm tay trên đơn thì không xét tuổi: đừng đặt đợt giá cho bia, và đừng giảm tay bia cho người chưa đủ 18.
Rượu không tính vào điều kiện nào, nhưng phí giao là của cả đơn: đơn có rượu mà hàng khác đủ điều kiện thì phí giao vẫn được giảm.

**Tra lại:** 06/01/2027 (hết chương trình quốc gia; thêm đợt mới vào gói khi Bộ Công Thương công bố), 01/02/2027 (NĐ 444), 01/3/2027 (ngày lễ mới 27/7, 24/11), 01/7/2027 (Luật Cạnh tranh sửa đổi), và mỗi khi Thủ tướng công bố lịch nghỉ Tết, Quốc khánh. Gói không có đợt nào cho một ngày thì hạn mức là 50%: quên cập nhật thì chặt hơn, không bao giờ lỏng hơn.

### Tách, gộp khách, giao diện cần có

- Chương trình đi theo nút của nó cùng mã, lượt, công tắc. Đơn của nhánh dùng chương trình ở nút TRÊN: đơn đi, lượt ở lại. Đơn giữ khoản giảm; huỷ đơn ở khách mới thì chương trình ở khách cũ vẫn đếm lượt đó (đếm dư, không bao giờ cho dư), gộp về thì tự khớp.
- Mức giảm tối đa, số mã, thương nhân của các nút trên được chép xuống nút gốc mới (`binding_below`): tách không gỡ giới hạn nào, nút gần nhất vẫn thắng; hàng cấm khuyến mại cũng chép xuống, và ở đó thì cộng. Gộp vào khách khác thì nút trên ở đó nói thay; chỗ nào các nút đó không đặt gì thì giữ giá trị cũ thành cài đặt của nhánh.
- Hai hồ sơ khách gộp làm một thì lượt đã dùng của cả hai tính chung NGAY (event `customers.customer_merged`, và `merged_ids` của hồ sơ), kể cả khi việc gộp xảy ra đúng lúc một đơn đang lấy lượt; trước đây có trường hợp chờ tới lượt khớp hằng tuần. Event tới nơi trong vài giây. Hồ sơ bị xoá đúng lúc đó thì lượt bỏ cả ID tài khoản, vì có thể chính người đó đòi xoá. Cửa hàng tự xoá hồ sơ đúng lúc đó cũng vậy, vì lúc ấy không phân biệt được: lượt vẫn tính vào tổng của chương trình, chỉ không còn tính vào giới hạn của riêng người đó. Xoá hồ sơ đã nhận gộp thì bỏ cả ID của các hồ sơ từng gộp vào nó.
- Người đòi xoá dữ liệu theo hồ sơ khách thì sổ bỏ cả ID hồ sơ lẫn ID tài khoản khỏi các đơn của họ, như `orders`. Khi `orders` bỏ tên một đơn (hết hạn giữ, hay tài khoản bị xoá đúng lúc đang đặt) thì lượt khớp hằng tuần bỏ theo.
- Hồ sơ khách gộp hay xoá ở một bên trong lúc tách, hay lúc module đang tắt: gộp về, bật lại, và mỗi Chủ nhật, sổ khớp lại theo `orders` và `customers`. Hồ sơ không tìm thấy thì để nguyên ID, vì có thể nó ở khách khác; bỏ ID là cho người đó thêm một lượt.
- Bản chép cài đặt nhận ID mới ngay sau khi tách xong, để hai nhánh của một khách ở chung một database được. Tách nhánh thứ hai vào cùng database mà kế hoạch báo `taken` ở `promotions_settings` thì chờ vài phút cho việc nền của khách tách trước chạy xong.
- Dời một nút sang nút trên khác: thứ tự giữa các cài đặt được đánh lại trong ngày. Dời rồi TÁCH ngay trong ngày đó thì xem lại mức giảm tối đa ở khách mới.
- Lần đặt đang dở đúng lúc tách mà không thành, dùng chương trình ở nút trên: lượt ở khách cũ chỉ được trả khi gộp về. Nâng giới hạn lên một nếu cần.
- Trang phải có: `/promotions/programs` (nhận `org_id`), màn `promotions.programs`. Trang bật chương trình phải hiện kết quả `GET /promotions/programs/{id}/check` kèm căn cứ.
- Website phải hiện với mỗi khuyến mại công khai: tên, địa chỉ, điện thoại người bán, địa bàn, thời gian, điều kiện, mức giảm hay quà; và số lượt còn lại đúng như `uses_left` nếu có hiện. Trang hàng lấy giá từ `GET /promotions/public/prices`; giỏ hàng luôn lấy từ `orders`.
- Người vận hành: khai thương nhân ở nút gốc trước khi dùng; cập nhật bản phát hành khi gói luật đổi; `APP_PROMOTIONS_LAW_PACK=none` chỉ cho máy chủ không bán gì ở Việt Nam.

### Giới hạn

- Báo cáo của một chương trình ở nút trên, sau khi một nhánh đã tách: tiền đã giảm vẫn gồm đơn của nhánh đó, doanh thu thì không, vì đơn đã đi.
- Mã giảm phí giao còn ít ngân sách: chưa chọn cách giao thì chưa nói là không dùng được, vì với phí nhỏ hơn nó vẫn dùng được. Mã như vậy cũng tốn thêm vài câu hỏi database so với mã không có; dò theo cách đó bị trần 20 mã chặn. Lúc đặt hàng, gõ nó cạnh một mã đã thua khoản khác thì lỗi nói về mã đã thua.
- **Hạ giá lâu dài trong lúc chương trình đang chạy:** luật đo từ giá ngay trước thời gian khuyến mại, module đo từ giá lâu dài hiện giờ. Giảm 50% lúc giá 200.000 rồi hạ giá còn 120.000 thì người mua trả 60.000, quá hạn mức. Muốn hạ giá lâu dài thì dừng chương trình trước.
- Tài khoản bị xoá ở khách mới trong lúc tách mà chưa từng có hồ sơ khách: ID của nó còn ở lượt dùng nằm bên khách cũ. Hồ sơ khách bị cửa hàng xoá (không phải người đó đòi xoá dữ liệu) trong lúc module tắt: ID còn ở lượt dùng như còn ở đơn, không dẫn tới đâu.
- Nhóm khách của chương trình (`group_ids`) không được kiểm là có thật: nhóm không còn thì không ai được dùng.
- Giá chưa gồm thuế (bảng giá sỉ) thì `POST /promotions/evaluate` bỏ qua dòng đó; đơn thật vẫn tính đúng vì `orders` cộng thuế trước.

## Module `shipping`

Do phiên thiết kế `shipping` chốt 26/12/2026 (phần 1). Việc để lại cho phần 2 ở cuối mục.

### Ranh giới

| Thuộc `shipping` | Thuộc module khác |
| --- | --- |
| Cách giao, vùng giao, bảng phí, nơi gửi hàng, kiện hàng và hành trình của nó, nói chuyện với hãng vận chuyển, ghi nhận tiền thu hộ và chỗ lệch với hãng | Đơn, địa chỉ người nhận, thuế, khoản tiền của đơn: `orders`. Trừ kho, nhập lại: `inventory`, do `orders` gọi. Bộ nối tới từng hãng, tài khoản và khoá ở hãng: module bộ nối, ngoài repo này. Tiền hãng chuyển về, phí trả hãng: `finance` |

- **Trung lập với hãng.** Repo này không có bộ nối nào, chỉ có hợp đồng `shipping::api::Carrier`. Bộ nối là một module khởi động TRƯỚC `shipping`, góp phần của nó bằng `contribute::<dyn shipping::api::Carrier>` (27/12/2026, thay `plug_carrier`): địa chỉ nhận tin phải khai lúc khởi động. Gói của khách không có bộ nối thì hãng đó không hiện, không chọn mới được, không có giá; kiện đã đặt vẫn nghe tin, huỷ, in nhãn được. Đăng ký sau `shipping` thì bộ nối không được dùng và có một dòng log lỗi. Chưa có bộ nối nào thì "tự giao" (`own`) và "nhận tại cửa hàng" (`pickup`) chạy trọn vẹn; mã vận đơn gõ tay, trạng thái bấm tay hay nhập bằng file.
- **Kiện không giữ tên, số điện thoại, địa chỉ người nhận.** Lúc đặt vận đơn thì hỏi `orders` rồi gửi thẳng cho hãng. Vì vậy xoá, hết hạn dữ liệu của người mua chỉ phải làm ở một chỗ; ngoại lệ duy nhất là nhãn giữ để in lại, tự xoá sau 3 ngày. Kiện giữ mã tỉnh, xã để thống kê.
- **Một chiều:** `shipping` gọi `orders`; `orders` chỉ biết trait `ShippingRates`. `shipping` nghe event của `orders` để theo kịp khi người ta bấm ở màn hình đơn.

### Cách giao và phí

- **Cách giao** thuộc một nút, dùng được ở nút đó và các nút dưới. Nút dưới tự bật / tắt được cho mình; nút gần nhất có nói thắng. Ở chính nút của cách giao thì chỉ có một chỗ nói: `active` của nó.
- **Gói của khách không có `shipping`:** đơn mới dùng bảng phí của `orders`, dù ở đây còn cách giao: cửa hàng không mở được trang nào ở đây để sửa phí. Kiện đã lập giữ nguyên; đơn đang có thì đi tiếp ở màn đơn.
- **Nơi bán chưa có cách giao nào ở đây thì bảng phí đơn giản của `orders` (`/orders/shipping-methods`) vẫn dùng.** Lập cách đầu tiên (ở nút đó hay nút trên) là chuyển hẳn sang đây, kể cả khi tắt hết: tắt hết nghĩa là không giao, không phải là quay về bảng cũ.
- **Vùng** là danh sách tỉnh, xã đang có hiệu lực. **Dòng phí** chọn theo thứ tự: vùng nêu địa chỉ rõ nhất (xã, rồi tỉnh, rồi dòng không nêu vùng) → mốc tiền hàng cao nhất đã đạt → khung cân nặng hẹp nhất vừa. Vùng rõ nhất thắng TRƯỚC: vùng xa có bảng riêng mà hàng quá nặng thì không giao, không rơi về giá chung rẻ hơn.
- **Cân nặng** là số lớn hơn giữa cân thật và cân quy đổi theo thể tích (`volume_divisor`), cộng từ `catalog`. Hàng chưa có cân nặng tính 0 gam; `POST /shipping/quote` nêu tên các hàng đó.
- **Bảng phí có ngày hiệu lực**, bảng bắt đầu muộn nhất trong các bảng đã bắt đầu thì áp dụng, chỉ tính bảng đúng tiền tệ cửa hàng đang bán. Đổi tiền tệ thì lập bảng mới và xem lại `max_goods_minor`. Dòng phí nào cũng phải nêu số ngày giao, trừ cách người mua tới lấy. Bảng đã bắt đầu không sửa, không xoá riêng được; xoá cả cách giao thì các bảng của nó đi theo, và phí của đơn cũ vẫn ở đơn. Cách giao còn dùng làm bằng chứng thì tắt, đừng xoá. Sửa vùng thì áp ngay cho mọi bảng đang dùng nó. Đơn đã đặt giữ phí của nó.
- **Phí hỏi hãng mỗi lần** (`live_fee`): mọi cách giao hỏi cùng lúc, chờ tối đa 4 giây; hãng im hay lỗi thì cách đó không hiện, cách khác vẫn bán. Bộ nối bị gỡ thì mọi cách giao của hãng đó thôi bán, vẫn sửa và tắt được. Chỉ gửi cân nặng, chưa gửi kích thước. Hãng không nói số ngày thì người mua không thấy số ngày: bộ nối nên luôn trả. Cửa hàng chưa khai tài khoản ở hãng (`Carrier::ready`) mà bật cách giao có bảng phí của hãng đó thì vẫn bán được, và lúc đặt vận đơn hãng mới từ chối: màn cài đặt nên hiện `ready`.
- **Khuyến mại phí giao trừ SAU phí ở đây:** module này trả phí đầy đủ, `orders` hỏi `promotions` khoản giảm trên phí đó rồi mới ra tổng đơn. Mức miễn phí giao (`free_from_minor`) xét tiền hàng sau khi giảm. Thu hộ là số đơn còn nợ, tức đã trừ mọi khoản giảm; huỷ kiện rồi gói lại không động tới khoản giảm, chỉ huỷ đơn mới trả lượt.
- Phí đã gồm thuế, số nguyên; phép nhân theo nấc cân qua `modules-money`. Phí giao chịu thuế theo `shipping_tax_category` của `orders`.
- **Lời hẹn ngày giao chốt lúc ĐẶT HÀNG**, đếm từ ngày đặt, giữ ở đơn (`promised_from`, `promised_by`). Kiện chép lại; gửi muộn, đổi bảng phí, hãng im đều không dời nó. Đơn không có lời hẹn (nhân viên gõ phí, bảng phí đơn giản) thì hẹn từ ngày lập kiện. Quá hẹn thì người mua và cửa hàng được báo một lần, kể cả khi đơn chưa
  có kiện nào hay được bấm giao thẳng ở màn đơn (`Orders::overdue`). Đơn trả trước còn nợ thì chưa ai bị coi là trễ. Đơn, trang của người mua, câu trả lời lúc đặt đều nêu ngày hẹn. Giới hạn: đơn chuyển khoản trả muộn vẫn đếm từ ngày đặt; lúc đặt chỉ so lại tổng tiền, nên số ngày vừa đổi mà phí không đổi thì hẹn theo số mới.
- **Người mua luôn được xem và đếm hàng trước khi trả tiền** (`inspection`: `look`, hay `try` khi cho thử). Không có lựa chọn cấm xem, vì luật cấm.

### Kiện và đơn

- Phần 1: một đơn một kiện còn sống, chứa mọi hàng vật lý. Bảng đã sẵn cho nhiều kiện (`position`, dòng hàng riêng của kiện); chỉ chỗ lập kiện chặn. Huỷ kiện thì lập được kiện khác, số `<số đơn>-<thứ mấy>`.

| Trạng thái | Nghĩa | Đơn làm theo |
| --- | --- | --- |
| `waiting` | chờ lấy | |
| `ready` | sẵn sàng để người mua tới lấy (chỉ `pickup`) | |
| `picked_up`, `in_transit` | đã lấy, đang giao | `shipped`: hàng rời kho |
| `failed` | giao hụt, còn giao lại được | |
| `delivered` | đã giao | `delivered` với lúc giao THẬT: chốt thuế |
| `returning` | đang về | |
| `returned`, `lost` | đã về, mất | khi người nói hàng còn bán lại được không (`restock`): đơn đóng, `undelivered` |
| `cancelled` | huỷ trước khi đi | |

- Người mua thấy các chặng của hành trình, cả tin của hãng tới muộn; không thấy điều nhân viên ghi mà không đổi gì.
- Hãng quét "đang giao" ở kho nữa thì thêm một chặng vào hành trình, trạng thái giữ nguyên.
- **Nhảy cóc về phía trước được, lùi thì không.** Hãng bỏ sót hay báo sai thứ tự là chuyện thường. Tin cũ hơn điều đã biết thì vào hành trình (`moved: false`), không đổi trạng thái; trừ "đã giao", và "đã về", "mất" do NGƯỜI đã xem hàng nói. Không ra khỏi `delivered`, `cancelled` hay kiện đã đóng: hàng trả sau khi đã nhận là việc trả hàng của `orders`. Hành trình chỉ ghi thêm, có người ghi, lúc xảy ra và lúc ghi.
- **Kiện và đơn là hai module nên một bước đi ba nhịp:** ghi ý định vào kiện → gọi `orders` ngoài transaction → ghi kết quả. Máy chủ dừng ở đâu thì job mỗi 15 phút hay người bấm lại làm nốt, không gì xảy ra hai lần. Trong lúc đó lệnh khác nhận `shipping.parcel_busy`.
- **Nhân viên (và file nhập) bấm mà đơn từ chối thì kiện đứng yên**, lỗi nói đúng lý do của đơn. **Hãng báo mà đơn từ chối thì kiện vẫn ghi sự thật** và mang `problem` cho tới khi có người sửa rồi bấm thử lại, hay lượt đầu ngày tự thử.
- **Lúc giao:** người gõ ngày xa hơn 7 ngày cần `orders.deliveries.backdate` (module này tự kiểm). Giờ của hãng ở tương lai thì lấy lúc nhận; trước lúc hàng rời cửa hàng thì lấy lúc đó. Đơn đã ghi giao trước rồi thì kiện theo ngày của đơn, vì thuế đã chốt.
- **`orders` có thêm** cho việc này: lúc hàng rời cửa hàng thật (`Parcel::left_at`, cột `left_at`), nên hãng báo muộn vẫn ghi đúng ngày giao; mã cách giao đã chọn (`shipping_code`); lời hẹn ngày giao và dấu đã báo trễ (`overdue`, `told_late`); `order_of_buyer`, `collected`, `tell_buyer`; số ngày giao trong lựa chọn lúc đặt; lúc địa chỉ giao được sửa lần cuối (`address_changed_at`).
- **Người mua tự tới lấy thì kiện không có tên bên giao, không có mã vận đơn**, và đơn `pickup` không đổi được sang gửi đi: gửi đi là bán từ xa, phí và cách trả tiền của nó chưa hề được xét. Địa chỉ người mua khai cho hàng rượu, bia không phải là nơi giao nên không tới `shipping`.
- **Hàng không được nhận tiền mặt** (`OrderInfo::cash_allowed`): không lập kiện thu hộ, không ghi được tiền mặt (`shipping.cash_not_allowed`). Hãng vẫn báo đã thu thì đó là chuyện đã xảy ra: khoản mang `orders.cash_not_allowed`, chờ người.
- **Đơn trả trước phải trả đủ rồi mới gói** (`shipping.order_not_paid`), như bước chuẩn bị của `orders`: đặt vận đơn là mất tiền thật.
- **Đơn huỷ khi hàng còn ở cửa hàng:** kiện và vận đơn huỷ theo. Hãng không chịu huỷ, hay hàng đã đi, thì kiện mang `shipping.order_cancelled` tới khi hàng về.
- **`problem` do một chỗ quyết** (`problems.rs`). Ba loại: *ở lại tới khi có người hay hàng về giải quyết* (`shipping.order_cancelled`, `shipping.carrier_disagrees`), lệnh khác làm được cũng không xoá; *lệnh vừa rồi bị từ chối*, hết khi lệnh đó hay bước sau nó làm được; *hãng đang cầm điều đơn nay nói khác* (`shipping.address_changed`, `shipping.cash_changed`), tính từ các cột của
  kiện chứ không nhớ riêng. Nhiều điều cùng vướng thì hiện điều đứng trước.
- **Sửa địa chỉ ở đơn sau khi hãng đã nhận nó:** kiện mang `shipping.address_changed`; phần 1 không tự báo hãng. Huỷ kiện rồi gói lại, hay sửa ở trang của hãng rồi ghi `carrier_has_address: true`. Kiện chỉ giữ LÚC địa chỉ được sửa, không giữ địa chỉ. Giới hạn: hãng im ở lần đặt đầu rồi địa chỉ được sửa thì kiện vẫn báo, dù có thể hãng chưa từng nhận bản cũ; đổi xã trong cùng tỉnh thì đơn giữ phí và cách giao cũ, kể cả khi bảng phí nay tính theo xã
  hay cách đó không tới xã mới; nhân viên tự xem lại.
- **Lối ra khi kiện và đơn không còn khớp được** (`POST …/close`, có ghi chú): hãng đã giao cho một đơn đã huỷ, hay nói khác về một kiện đã đóng ở đây (vẫn lấy kiện đã huỷ, giao kiện đã ghi là về: `shipping.carrier_disagrees`). Đóng chỉ là thôi nhắc: không đổi kho, tiền, trạng thái. Hàng về thì ghi `returned` thay vì đóng. Người mua giữ hàng thì người làm sửa kho bằng phiếu điều chỉnh, vì đơn đã huỷ đã nhả hàng.
- **Thứ tự khoá:** cách giao → vùng; kiện → tiền thu hộ. Không giữ khoá nào khi gọi `orders` hay hãng.

### Hãng vận chuyển

- **Đặt, huỷ vận đơn không bao giờ làm hai lần:** hợp đồng bắt bộ nối dùng `parcel_id` làm khoá chống trùng ở hãng; hãng im thì trạng thái `to_book` / `to_cancel` ở lại và job hỏi lại. Hãng từ chối (`409` / `422` của bộ nối) thì kiện mang mã của hãng, người sửa rồi đặt lại. Mọi lỗi khác, cả khoá API hết hạn, là chưa biết kết quả. Hãng "không" ở lần hỏi LẠI thì tìm vận đơn (`find`) trước khi tin là không có.
- **Đã nhờ hãng đặt mà chưa biết kết quả thì không bao giờ quên** (`asked_minor` có, mã vận đơn không): hàng còn ở cửa hàng thì hỏi lại; hàng đã đi, kể cả đã giao, thì chỉ TÌM vận đơn đã có (`Carrier::find`), không đặt cái mới, vì tin và tiền của hãng tìm kiện bằng mã; hãng nói không có, ít nhất hai phút sau lệnh đặt cuối, thì kiện mang `shipping.not_booked`. Huỷ một kiện như vậy thì nhờ hãng huỷ hai lần cách nhau vài phút, phòng khi lệnh đặt còn trên đường. Đang nhờ huỷ mà hãng báo hàng đã đi: bỏ lệnh huỷ. Mỗi lần gọi hãng chờ tối đa 20 giây; hãng treo ba lần trong một lượt job thì để lượt sau, kiện lâu chưa hỏi nhất được hỏi trước, và việc với tiền, với tin làm trước.
- **Địa chỉ nhận tin** `/api/v1/shipping/webhooks/{hãng}/{mã}` do cổng nhận của core cấp và giữ (`autoxide_kernel::inbound`, 27/12/2026): mỗi khách một địa chỉ mỗi hãng, dẫn xuất từ khoá máy chủ (không lưu, không đoán được). Địa chỉ chỉ để tìm khách; **bộ nối phải kiểm chữ ký** trên đúng các byte nhận được, bằng khoá của khách đó (`Carrier::check_message`).
  Bộ nối cũng chọn câu trả lời (`answer`, `refusal`), nên hãng đòi thân riêng, hay có tin bắt tay, thì nối được. Core lo cỡ, nhịp, tách / gộp, và nhớ tin đã nhận 30 ngày.
  - **Đường dẫn giữ nguyên nhưng phần mã cuối địa chỉ thì khác bản trước**, vì core dẫn xuất nó theo cách của mình: địa chỉ đã dán từ trước không còn dùng được, phải dán lại. Không giữ thêm đường cũ: chưa có bộ nối nào chạy với bản trước, và hợp đồng của bộ nối cũng đổi nên bộ nối nào cũng phải sửa cùng lúc.
  - `shipping` vẫn giữ sổ tin của riêng nó (`shipping_update`), không dựa vào sổ 30 ngày của core: cùng mã tin mà nội dung khác là hai tin, một tin có thể tới qua hai địa chỉ sau khi gộp, và tin đã bỏ mà hãng gửi lại thì phải được xét lại.
  - Core gọi `receive` trong transaction của nó, ở khách nắm tài khoản; ở đó chỉ GHI LẠI tin. Làm theo là việc của job `shipping.follow_updates` ngay sau đó, nên hãng không phải chờ, và một kiện đang bận không làm hỏng câu trả lời.
- **Tin ghi lại trước rồi mới làm theo** (`shipping_update`): mỗi tin một dòng theo mã tin của hãng + mã vận đơn + nội dung (trạng thái, số tiền), nên gửi lại không làm hai lần. Tin về mã chưa ai biết (hãng báo trước cả câu trả lời đặt) chờ ba ngày rồi bị bỏ, có lý do; gõ mã sau đó rồi nhờ hãng gửi lại thì tin được làm. Giữ 60 ngày. Bộ nối đưa tin thiếu mã tin (hay mã quá dài) thì lấy nội dung làm mã; thiếu mã vận đơn thì tin không nói về kiện nào, bỏ và ghi log.
- **Gói của khách không có bộ nối thì không chọn MỚI hãng đó được** (`shipping.carrier_not_available`), kể cả khi nhân viên nêu thẳng cách giao; gọi lại lệnh cũ của đơn đã có kiện thì vẫn ra kiện đó. Đơn mà người mua đã chọn hãng đó lúc còn dùng được thì vẫn gửi: họ đã trả phí theo cách đó, và kiện đã đặt thì vẫn phải theo dõi, in nhãn, huỷ được.
- Hãng báo "đã về", "mất": đơn chưa đóng, chờ người xem hàng và nói còn bán lại được không. Hãng báo "đã huỷ", "chờ lấy": không làm gì, vì huỷ kiện là lệnh của cửa hàng.
- **Nhãn** hỏi hãng một lần rồi giữ 3 ngày ở `files`, tới khi hàng đi (`RecordFiles::store`, bản ghi `shipping.parcel:<id>`; 27/12/2026), để in lại được khi hãng không trả lời; `?again=true` thì hỏi lại hãng. Có quyền riêng (`shipping.labels.read`), và mỗi lần đọc đều vào nhật ký đọc dữ liệu cá nhân.
  - **Nhãn là dữ liệu cá nhân của NGƯỜI MUA**, nên file không ghi tên nhân viên bấm in (`uploaded_by`): nếu ghi thì nó nằm trong file của họ và trong bản xuất dữ liệu của họ. Ngoài module này chỉ người có `files.manage` thấy file; file nhãn được giữ kín cùng kiện (`RecordFiles::hide`) ngay sau khi lưu, và lần nữa trước mỗi lần in lại, nên không ai lập link công khai cho nó, kể cả người quản lý file. File lưu từ trước bản này thì được giữ kín ở lần in lại kế tiếp, không thì tự xoá trong 3 ngày. Hết 3 ngày thì không đưa ra nữa, và job của core xoá hẳn trong vòng một giờ.
  - Giữ không được (`files` tắt, hết chỗ, không nhận loại file đó, chưa quét xong virus, kho file không trả lời trong 5 giây) thì nhãn vẫn tới tay người bấm, lần sau hỏi lại hãng. Gói không có `files` thì vẫn giữ được: đó là file của `shipping`, không phải của người dùng.
  - **Bản giữ chỉ đúng với địa chỉ và số tiền thu hộ lúc in.** Đơn đang khác với điều hãng cầm thì lần nào cũng hỏi hãng và không giữ câu trả lời (người làm có thể vừa sửa ở trang của hãng), và báo hãng đã có địa chỉ hay số tiền mới thì bản cũ không được đưa ra nữa: dán nhãn cũ là hàng tới nhầm nhà, hay thu nhầm tiền.
  - **Chỉ bản của lần hỏi gần nhất mà hãng ĐÃ TRẢ LỜI là còn đúng** (`shipping_parcel.label_asked_at`): lần đó không giữ được, hay hãng từ chối, thì lần sau hỏi lại, không quay về bản cũ. Hãng không trả lời thì bản đang giữ vẫn dùng. Nhiều người bấm cùng lúc thì mỗi lần hỏi một file.
  - **Hàng đã đi thì không đưa bản giữ ra nữa**, vì người mua có thể đã đòi xoá dữ liệu. File còn lại tự xoá trong 3 ngày kể từ lúc in, chỉ người có `files.manage` thấy.
  - Sau khi tách, bản đang giữ đi theo kiện: khách mới in lại được dù vận đơn là của tài khoản cũ.

### Thu hộ

- **Chỉ ghi nhận, không giữ tiền, không số dư.** Mỗi kiện nhiều nhất một khoản (`shipping_cash`). Số đã thu (hãng báo, file nhập, người bấm) thành khoản tiền mặt của đơn qua `Orders::collected`, khoá `shipping:<ID khoản>`, nên báo lại, chạy lại không ghi hai lần.
- **Lần báo đầu tiên thắng.** Báo lại số khác: không ghi đè, giữ số kia ở `also_told_minor`, đánh dấu `odd` với lý do `shipping.cash_reported_twice`; người đã đóng rồi mà hãng nhắc lại đúng số đó thì thôi. Khoản đã vào đơn thì máy không tự đổi: có khi lần báo SAU mới là sai, và sửa tiền của một đơn là việc của người. Đổi lại, số sau không bao giờ im lặng, kể cả khi khoản đó đã lệch từ trước: cửa hàng được báo thêm một lần cho mỗi số mới, và số liệu tổng quan đếm mọi khoản lệch chưa ai đóng. Thu khác số phải thu, hay đơn từ chối (nhân viên đã ghi tay chính tiền đó, số vượt quá số còn nợ): cũng `odd`, có thông báo, và người đối soát đóng lại bằng ghi chú. Đóng không đổi con số nào.
- **Hai con số ở kiện:** `cash_minor` theo số đơn còn nợ tới khi giao; `carrier_cash_minor` là số hãng đã được nhờ thu, ghi TRƯỚC khi gọi hãng và giữ nguyên ở mọi lần hỏi lại. Khác nhau thì kiện mang `shipping.cash_changed`: huỷ rồi lập kiện mới, hay sửa ở trang của hãng rồi ghi số mới vào `carrier_cash_minor`.
- **Tiền hãng báo không bao giờ mất im lặng:** báo trên kiện đã đóng, đã huỷ, hay ở tin tới muộn vẫn thành khoản của đơn, hoặc khoản lệch chờ người. 0 đồng chỉ có nghĩa khi đã giao. Khoản bị đơn từ chối: gỡ chỗ vướng ở đơn rồi ghi lại đúng số đó thì nó vào đơn.

### Quyền

Theo nút BÁN của đơn: `shipping.read` (không có dữ liệu người mua), `shipping.write`, `shipping.labels.read` (dữ liệu cá nhân), `shipping.cash.write` (tiền), `shipping.manage`. Người ghi kiện không cần quyền nào của `orders`: `shipping.write` là quyền cho đơn đi theo kiện. Hai ngoại lệ đã nêu: ngày xa và tiền. Bật / tắt cách giao kiểm quyền
ở nút đang bật tắt. Địa chỉ nhận tin cần `shipping.manage` ở gốc, vì nó là của cả khách. Agent ghi tiền thu hộ thì chờ người duyệt, và chỉ qua `record_collection`: ở bước "đã giao" hay file nhập thì agent không kèm số tiền được (`shipping.cash_needs_person`).

### Người mua

- Tra hành trình bằng tài khoản (`GET /shipping/me/orders/{id}`), hay số đơn + mã (`POST /shipping/guest/view`): ai được xem do `orders` quyết (`order_of_buyer`), mọi cách sai trả lời giống nhau, đếm theo địa chỉ mạng. Không có ghi chú, `problem`, ai ghi.
- `GET /shipping/public/services`: trang chính sách giao hàng luật đòi (ai giao, vùng gồm tỉnh xã nào, số ngày, phí và cách quy đổi cân nặng, giới hạn, được kiểm hàng thế nào). Cửa hàng còn dùng bảng phí đơn giản của `orders` thì trang này rỗng: lập cách giao ở đây, hay tự viết trang chính sách ở `content`.

### Dữ liệu cá nhân

ID nhân viên: xuất cho họ, bỏ khi tài khoản bị xoá. Ghi chú có thể nhắc tới người mua: tự bỏ 90 ngày sau khi kiện đóng; tin của hãng, của file nhập: 60 ngày sau khi làm xong. Event, thông báo chỉ có ID, số, trạng thái, số tiền. Nơi gửi là địa chỉ cửa hàng.

### Sáu thứ, và vì sao

- **MCP:** mọi endpoint của nhân viên trừ nhãn (tên, địa chỉ người mua không đi vào hội thoại của agent). Phần của người mua, của hãng không có tool.
- **AI:** không trường nào được quét: ghi chú chỉ nhân viên đọc, chữ về cách giao do người quản lý viết.
- **Thông báo:** người mua: đang giao, giao hụt, sẵn sàng tới lấy, tới muộn hơn đã hẹn. "Đã đưa cho vận chuyển" và "đã giao" thì `orders` đã báo, ở đây không báo lần nữa. Cửa hàng: giao hụt, hàng về, kiện vướng, trễ hẹn (kể cả đơn chưa gói), tiền lệch (mỗi số tiền khác nhau hãng báo là một lần), tin của hãng chờ người quá một ngày. Đơn đã huỷ thì người mua không nhận tin nào nữa.
- **Nhập / xuất:** nhập trạng thái hàng loạt (`shipping.parcel_updates`); dòng hợp lệ được ghi lại rồi làm theo ngay sau đó, dòng đơn từ chối nằm ở `GET /shipping/updates?state=refused`, sửa nguyên nhân rồi nhập lại đúng file đó là được làm lại. Dòng đã làm xong nhập lại thì không làm gì; dòng nêu thêm số tiền là dòng khác; dòng giao hụt phải nêu lúc nào, vì mỗi lần hụt là một lần. Xuất kiện có lọc (`shipping.parcels`), không có dữ liệu người mua. Bảng phí, vùng: không có file, đổi vài lần một năm, qua API và MCP.
- **Tìm kiếm chung:** mã vận đơn hay số đơn gõ đủ. **Số liệu:** chờ gửi, giao hụt, hàng về chờ xem, đang vướng, tiền thu hộ lệch chưa đóng, tin của hãng chờ người quá một ngày; `GET /shipping/stats`: theo trạng thái, tỉ lệ không giao được, thời gian giao trung bình (không tính người mua tới lấy).

### Tách, gộp khách, việc người vận hành

- Kiện đi theo nút bán cùng dòng hàng, hành trình, tiền, tin. Bước đang dở với đơn, tiền chưa vào đơn, tin đang làm dở đều đi cùng, và khách mới làm nốt ngay sau lượt tách / gộp. Tin chưa ai làm thì ở lại khách đã nhận nó, và lượt job của khách đó (mỗi 15 phút) đưa nó tới khách đang giữ kiện.
- **Vận đơn gắn với tài khoản của khách đã đặt nó** (`booked_in`). Sau khi tách, hãng vẫn gửi tin về kiện cũ tới địa chỉ cũ, và tin tới đúng kiện ở khách mới. Chỉ tài khoản đã đặt nói được về kiện đó, nên hai khách không nói được gì về kiện của nhau dù trùng mã.
  - **Tài khoản MỚI của nhánh đã tách mà dán nhầm địa chỉ của khách cũ thì bị từ chối** (hãng nhận `503`), trừ khi có kiện đặt bằng chính tài khoản đó mang mã trong tin, ở nhánh ấy hay ở khách đã tách tiếp khỏi nó (khách nào chưa trả lời thì nhận tin và để nó chờ): nhận rồi mà không ai có kiện của tin thì tin mất mà không ai biết. Hãng thường gửi lại, nên sửa địa chỉ sớm thì tin vẫn tới.
- **Huỷ, đặt lại, lấy nhãn của kiện đặt bằng tài khoản khách khác thì không gọi hãng** (`shipping.booked_elsewhere`): người làm ở trang của hãng rồi ghi kết quả.
- **Người vận hành, trước khi tách / gộp:** in nhãn các kiện đang chờ; xử lý hết kiện `booking` `to_book`, `to_cancel`. Hãng đã cấp lại cùng một mã cho hai kiện ở hai bên thì không gộp được (`tenancy.relocation_rows_refused`, không mất gì), vì một khách chỉ có một kiện cho mỗi mã hãng trả; chưa có cách gỡ qua API. Trong lúc chuyển, hãng nhận `503` và gửi lại. Đơn chưa gói mà người mua chọn cách giao ở nút trên: gói trước khi tách, hoặc sau đó chọn cách khác lúc gói (`shipping.service_gone`).
- **Sau khi tách:** khách mới khai tài khoản ở hãng trong bộ nối, dán địa chỉ nhận tin MỚI (`GET /shipping/carriers`) vào trang của hãng cho tài khoản mới; giữ tài khoản cũ và địa chỉ cũ tới khi giao hết kiện cũ. Khai nơi gửi hàng nếu trước đó dùng của nút trên. Nhánh còn dòng phí cũ ở `/orders/shipping-methods` mà cách giao nằm ở nút trên: bảng phí cũ dùng LẠI ngay sau khi tách, nên xoá các dòng đó trước khi tách, hay lập cách giao ở nhánh trước.
- **Sau khi gộp:** khách nhận nắm luôn tài khoản của khách bị gộp (`shipping_account`): địa chỉ cũ vẫn mở, và chữ ký nay kiểm bằng khoá của khách NHẬN, nói được về mọi kiện của tài khoản khách nhận nắm, không bao giờ bằng khoá của khách khác từng tách ra từ khách bị gộp. **Nên đổi khoá ký ở hãng cho khớp và GIỮ địa chỉ cũ:** địa chỉ cũ nói rõ tin là của tài khoản nào. Đổi địa chỉ ở hãng sang của khách nhận cũng được, nhưng khi hai tài khoản trùng mã thì tin phải chờ người xem. Chưa đổi gì thì tin bị từ chối (hãng nhận `503` vì từng có lượt gộp, và gửi lại) và
  người bấm trạng thái bằng tay. Đổi địa chỉ rồi thì tin về kiện của những nhánh từng tách ra từ khách bị gộp vẫn tới đúng chỗ; tách tiếp thì tài khoản ở lại với khách nhận. Vùng hai bên cùng có thì giữ bản của khách nhận: xem lại phí. Khách bị gộp còn dùng bảng phí đơn giản của `orders` mà gốc khách nhận có cách giao ở đây thì chuyển sang cách giao đó: xem lại giá trước khi gộp.
- **Khách ghi trong địa chỉ đang bảo trì hay đang được dời:** hãng nhận `503` và gửi lại; tạm nghỉ, chỉ đọc hay gói không có `shipping` thì hãng nhận `403`, và hãng nào không gửi lại sau `403` thì phải nhờ họ gửi lại. Nhưng khách ở NHÁNH đã tách ra mà tạm nghỉ hay chỉ đọc thì không chặn khách khác: hãng nhận `200`, tin chờ ở khách nắm tài khoản và tự đi tiếp khi khách kia trở lại (chờ tối đa 60 ngày). Tách ra rồi gộp về thì kiện `elsewhere` huỷ và đặt lại được như cũ.
- **Mã người gõ là lời của người, không phải của hãng.** Nó thuộc tài khoản của khách đang giữ kiện; khách từng gộp thì người làm có thể đã đặt bằng bất kỳ tài khoản nào khách đó nắm, nên kiện nhớ cả nhóm (`shipping_parcel.code_homes`). Nó thua mã do chính hãng trả lời: hãng trả một mã đã có người gõ vào kiện khác thì mã là của kiện hãng nói, kiện kia mang `shipping.tracking_code_taken` để người xem lại. Module không nhờ hãng huỷ hay in nhãn bằng mã gõ tay
  (`shipping.booked_by_hand`): gõ nhầm là đụng tới hàng của đơn khác. Mã gõ tay sửa, xoá được khi kiện còn đi; kiện huỷ thì nhả mã ra, và chỉ còn nhận tin của mã đó khi đã hỏi được mọi khách mà không ai mang nó (có khách đang tạm nghỉ hay hỏng thì tin chờ, tối đa 60 ngày). Hãng đã được nhờ đặt mà chưa rõ kết quả, hay đã trả mã, thì không gõ đè được: huỷ kiện rồi lập kiện khác. Gõ một mã hãng đã trả cho kiện của nhánh đã tách ra thì bị từ chối; nhánh đó đang tạm nghỉ hay hỏng lúc gõ thì không hỏi được nên vẫn cho gõ.
- **Một tin của hãng làm ở đúng một kiện.** Chưa ai làm thì tin chỉ theo MÃ, không thuộc kiện nào, và ở khách đã nhận nó (tách nhánh không mang nó đi): sửa mã, huỷ kiện, tách hay gộp thì lượt sau tìm lại từ đầu. Bắt tay làm thì nó gắn vào kiện trong chính transaction ghi điều đầu tiên, và từ đó làm nốt ở kiện ấy dù mã có sửa. Kiện ở khách khác thì **dòng tin ở khách đã nhận nó là chỗ giành duy nhất**: ghi dòng ở khách kia, rồi đóng dòng gốc với điều kiện nó còn chờ và chưa kiện nào nhận; không đóng được thì bên kia không làm gì. Máy chủ dừng giữa hai bước thì lượt sau xem lại từ đầu. Cùng hãng, mã tin, mã vận đơn và nội dung (trạng thái, số tiền) là cùng một tin, dù tới qua địa chỉ nào. Nói khác thì là tin khác: hai tài khoản trùng số, hay hãng sửa lại điều đã báo. Trước khi tìm kiện thì hỏi mọi khách xem tin đã có kiện nào nhận chưa; khách không trả lời trong 4 giây, tạm nghỉ hay hỏng là khách CHƯA trả lời.
  - **Chưa hỏi đủ mọi khách thì chỉ kiện có mã DO HÃNG TRẢ mới nghe tin ngay.** Kiện có mã người gõ thì tin chờ (tối đa 60 ngày), và người vẫn ghi trạng thái, tiền bằng tay được. Tin từng đưa sang khách khác, hay kể chuyện xảy ra trước lúc kiện có mã (mã được cấp lại), thì mã nào cũng chờ. Đổi lại: một nhánh vừa tách mà tạm nghỉ thì tin về mã gõ tay của khách cũ tới chậm; vì tiền ghi nhầm đơn khó gỡ hơn tin tới chậm.
  - **Một mã người gõ vào kiện của hai đơn** (mỗi kiện ở một khách sau khi tách, hay gộp về lại): một trong hai là gõ nhầm, nên tin chờ người sửa mã; kiện đã xong thì mã không sửa được nữa, người ghi tay. Kiện đã xong quá 60 ngày, tính tới lúc chuyện trong tin xảy ra, thì không giành tin với kiện khác, ở khách nào, tài khoản nào hay mã của ai cũng vậy; kiện nào cũng cũ như thế thì xét như thường, trừ khi một kiện của đơn khác mang mã ấy vừa bị huỷ: hãng có thể đã cấp lại mã, nên tin chờ người xem. Hai kiện cùng một đơn thì lấy kiện còn đi, hay kiện mới hơn.
  - **Một tài khoản ở hãng cấp lại mã cho kiện khác:** giờ của chuyện trong tin nói nó là của kiện nào, tức kiện nhận mã sau cùng (`code_at`) tính tới lúc đó. `code_at` là lúc máy chủ BIẾT mã, có thể vài ngày sau khi hãng cấp nếu câu trả lời đặt bị mất, nên chuyện xảy ra từ lúc lập kiện sau (trừ 24 giờ, vì có hãng chỉ báo ngày, có bộ nối đọc nhầm múi giờ) tới `code_at` thì không rõ của kiện nào và tin chờ người xem. Kể cả khi chỉ thấy một kiện: hãng trả mã sau khi kiện được lập, nên chuyện xảy ra quá 24 giờ trước đó không phải của nó (mã người gõ thì vẫn nhận, vì hàng có thể đi trước khi người ta lập kiện). Trạng thái kiện không dùng để chọn: tin "đã giao" của kiện cũ có thể đã mất, và kiện cũ trông như còn đi sẽ giành tiền của kiện mới. Giới hạn: hãng đã cấp lại mã mà máy chủ chưa biết (câu trả lời đặt còn mất), và tin tới đúng lúc đó, thì chỉ thấy kiện cũ nên tin vào kiện cũ. Hãng ghi giờ GỬI tin thay cho giờ thu tiền thì tiền báo muộn của kiện cũ vẫn vào kiện mới: bộ nối phải lấy giờ của chính việc đó. Có nhánh chưa trả lời mà khách này có kiện mang mã hãng trả thì kiện đó vẫn nhận tin ngay, dù mã có thể đã sang kiện của nhánh kia: không thì một nhánh nghỉ chặn tiền của mọi kiện. Kiện đã huỷ không bao giờ là câu trả lời chắc khi còn khách chưa trả lời: mã đó có thể đã sang kiện của khách ấy.
  - Nhánh đã tách đi quá 180 ngày thì không phải chờ nó nữa: kiện đặt trước lúc tách đã xong từ lâu. Khách từng gộp cũng vậy, tính từ lượt gộp (`shipping_account.joined_at`); gộp chưa đủ 180 ngày thì còn chờ. Khách gộp từ trước bản này thì tính từ ngày lên bản này. Trừ tin từng đưa sang khách khác: khách nhận nó có thể vừa làm nó.
  - **Sau khi gộp khách, một chữ ký nói thay cho nhiều tài khoản ở hãng** (27/12/2026), mà tin không nói nó của tài khoản nào. Khi đó phải nghe đủ mọi khách, và mọi kiện mang mã ấy (hãng trả hay người gõ, ở khách nào cũng vậy) phải thuộc cùng một tài khoản; không thì tin chờ người xem. Tin đã làm mà hãng gửi lại cũng vậy: có kiện của tài khoản kia mang cùng mã thì không biết là gửi lại hay là tin giống hệt của họ.
    Đổi lại: khách từng gộp mà có nhánh vừa tách đang tạm nghỉ thì tin nào cũng tới chậm. Chỉ gặp khi tin tới địa chỉ của khách NHẬN; xem điều dưới.
  - **Địa chỉ nhận tin nói rõ tài khoản khi nó là của khách đã gộp vào đây** (core 0.9.1, `InboundRequest::issued_by`): không ai được đưa địa chỉ đó nữa, nên tin tới đó chỉ là của tài khoản ấy (và của những khách từng gộp vào nó trước). Không phải đoán giữa các tài khoản (mã người gõ thì vẫn phải nghe đủ mọi khách, như khi chưa gộp). Địa chỉ của chính khách nhận thì không nói lên gì: sau khi gộp người vận hành có thể đã dán nó cho mọi tài khoản.
  - **Tin đang chờ nói vì sao** (27/12/2026; lọc bằng `GET /shipping/updates?problem=true`): `shipping.update_undecided` (chưa hỏi đủ, hai tài khoản có cùng mã sau khi gộp, hay hai đơn có cùng mã gõ tay), `shipping.update_handed_over` (từng đưa sang khách khác), `shipping.tracking_code_unknown` (tin có tiền mà quá một ngày chưa ai có mã đó, phần lớn là gõ nhầm mã; tin không có tiền thì không báo). Chờ quá một ngày thì cửa hàng được báo một lần và số liệu tổng quan đếm nó: sớm hơn thế thì phần lớn tự đi tiếp. Hết 60 ngày (mã không ai biết: 3 ngày) thì bị bỏ, lý do còn nguyên; tin có tiền thì chỉ bỏ sau khi cửa hàng đã được báo, kể cả khi khách vừa nghỉ lâu hơn hạn đó. Nhánh đang bảo trì cũng tính là chưa trả lời.
  - **Tin kể chuyện cũ hơn 58 ngày thì không tự làm** (`shipping.update_too_old`): sổ tin giữ 60 ngày, nên cũ hơn thế thì không còn biết tin đã làm chưa, mà làm lần nữa là ghi tiền hai lần. Tin có tiền thì chờ tới khi cửa hàng được báo (một ngày) rồi mới bỏ. Tin chờ một nhánh tạm nghỉ tới ngày thứ 58 cũng vậy. Người so với hãng rồi ghi tay.
  - **Số tiền không có thật** (âm, quá lớn): phần trạng thái của tin vẫn làm nếu làm được, tin mang `shipping.update_amount_unreadable` để người hỏi hãng. Tin còn chờ hay bị bỏ vì lý do khác thì `amount_unreadable` ở câu trả lời vẫn nói điều đó.
  - Khách vừa để hết 4 giây thì một phút sau mới hỏi lại, để một nhánh treo không ăn hết giờ của lượt job. Core theo dấu tối đa 32 khách từ một khách, và không nói khi nó dừng ở đó (đã ghi `docs/CORE-REQUESTS.md`): tách ra nhiều hơn thế thì kiện ở nhánh thứ 33 trở đi không nghe được tin gửi tới địa chỉ cũ, và module tưởng đã hỏi đủ mọi khách, nên một mã gõ nhầm ở khách khác có thể nhận tin của nó. Khách nào tách tới 32 nhánh thì ghi tay mọi kiện còn đi của tài khoản cũ.
  Tin chỉ nói được về những tài khoản mà chữ ký nắm LÚC nhận, đi qua bao nhiêu khách cũng vậy.
- **Vì vậy phải xử lý hết `to_book` trước khi tách:** vận đơn đặt bằng tài khoản cũ mà chưa kịp biết mã thì tin của nó nằm ở khách CŨ (`GET /shipping/updates?state=waiting`), và người ghi trạng thái, tiền ở kiện bằng tay.
- **Tin đang chờ lúc gộp** chỉ nói được về tài khoản đã gửi nó: chữ ký của nó kiểm bằng khoá cũ.
- **Cài lần đầu:** `AUTOXIDE_HTTP_PUBLIC_URL` để có địa chỉ nhận tin; nơi gửi (`PUT /shipping/senders/{org_id}`); cân nặng của hàng ở `catalog`; cách giao rồi bảng phí. Đổi khoá máy chủ: địa chỉ nhận tin đổi, địa chỉ cũ còn dùng được trong hạn xoay khoá.
- Trang phải có: `/shipping/parcels/{id}`, `/shipping/collections/{id}` cho nhân viên (thông báo mở tới), `/shipping/updates` (tin của hãng, thông báo mở tới). Màn `shipping.parcels`, `shipping.collections`, `shipping.updates`. Trang đơn của người mua hiện hành trình; trang chính sách giao hàng ở website.

### Căn cứ pháp lý (do AI rà 26/12/2026)

[G] bản gốc đã đọc, [C] bản chép.

| Văn bản, điều (hiệu lực) | Nội dung | Ở module |
| --- | --- | --- |
| Luật TMĐT 122/2025/QH15 Điều 11 khoản 3, Điều 12 khoản 1–3 (01/7/2026) [G]; Luật 19/2023/QH15 Điều 21 khoản 1, Điều 37 khoản 1 (01/7/2024) [G] | Trước khi đặt phải hiện cách giao, thời hạn, chi phí | Lựa chọn lúc đặt có tên, phí, số ngày (bắt buộc ở bảng phí); phí nằm trong tổng phải gửi lại |
| NĐ 248/2026/NĐ-CP Điều 13; Điều 8 khoản 1, Điều 9 khoản 2 (01/7/2026) [G] | Chính sách giao hàng công khai: cách giao, ai giao, thời hạn, giới hạn vùng, kiểm hàng | `GET /shipping/public/services` |
| Luật 19/2023/QH15 Điều 10 khoản 1 điểm i [G] | Cấm ngăn người tiêu dùng kiểm hàng | `inspection` không có lựa chọn cấm |
| Bộ luật Dân sự 91/2015/QH13 Điều 353, 354, 434 [G] | Giao chậm phải báo ngay | Lượt đầu ngày báo người mua khi quá ngày đã hẹn lúc đặt, dù hàng đã gói hay chưa |
| Bộ luật Dân sự Điều 441 khoản 1 [G] | Rủi ro thuộc bên bán tới lúc người mua nhận | Mất, hỏng trên đường: đơn đóng `undelivered`, tiền đã trả phải hoàn |
| Luật 48/2024/QH15 Điều 7 khoản 2; NĐ 254/2026/NĐ-CP Điều 9 khoản 1 (01/7/2026) [G] | Phí thu thêm thuộc giá tính thuế; hoá đơn lúc giao | Phí đã gồm thuế; ngày giao thật chốt thuế |
| NĐ 52/2024/NĐ-CP Điều 3 khoản 17, Điều 8 khoản 7, Điều 22 [G] | Thu hộ là dịch vụ trung gian phải có phép | Chỉ ghi nhận số hãng báo (suy luận: phần mềm ghi sổ không phải là thu hộ) |
| Luật TMĐT Điều 34 khoản 5, 6 [G] | Hãng được thu hộ, phải cấp hành trình | Hành trình, tiền thu hộ của kiện |
| Luật 91/2025/QH15 Điều 17, 19; NĐ 356/2025/NĐ-CP Điều 7 (01/01/2026) [G] | Chuyển dữ liệu cho bên giao hàng: thoả thuận, đúng mục đích | Chỉ gửi hãng lúc đặt vận đơn; bản duy nhất giữ lại là nhãn để in, 3 ngày, không đưa ra nữa khi hàng đã đi. Thoả thuận với hãng là việc của cửa hàng |
| Luật Bưu chính 49/2010/QH12 Điều 7, 12, 25, 26 [C]; NĐ 47/2011/NĐ-CP Điều 15a (sửa bởi NĐ 25/2022/NĐ-CP) [G]; NĐ 174/2026/NĐ-CP Điều 11 [G] | Hàng cấm gửi; khai đúng nội dung bưu gửi; tự giao hàng của mình không phải xin phép (suy luận) | Gửi hãng tên, SKU, số lượng từng món; hàng cấm bán đã chặn ở `catalog` |
| NĐ 444/2026/NĐ-CP Điều 63, 65 (01/02/2027) [G] | Mức phạt cho các dòng trên | Các dòng trên cửa hàng không tắt được |

Nguồn: Công báo (NĐ 248, 174, 254/2026; Luật 91/2015) và chinhphu.vn (bản hợp nhất 187, 180/VBHN-VPQH, 123/VBHN-NHNN; bản ký NĐ 444/2026, NĐ 25/2022). Chưa đọc được bản gốc toàn văn NĐ 47/2011. **Tra lại:** 01/02/2027 (NĐ 444), 01/3/2027 (NĐ 436/2026 sửa NĐ 52), 2027 (Luật Bưu chính sửa đổi), 01/7/2027 (Luật 27/2026).

### Phần 2

Nhiều kiện một đơn, giao một phần, gom kiện, điểm nhận hàng, bảo hiểm hàng, đổi địa chỉ khi đang giao; bảng kê đối soát của hãng; kích thước trong câu hỏi phí của hãng.
