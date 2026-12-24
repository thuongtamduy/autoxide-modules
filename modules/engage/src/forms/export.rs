//! Xuất bài gửi của một form ra CSV, cho bảng tính.
//!
//! - **Chặn công thức:** ô bắt đầu bằng `=`, `+`, `-`, `@`, tab hay CR (và dạng toàn chiều rộng của chúng) được thêm `'` đứng
//!   trước; không thì bảng tính chạy chữ người lạ gửi như công thức. Bên trong ô cũng vậy, sau `;`, tab và xuống dòng: bảng
//!   tính đặt dấu phân cách khác dấu phẩy thì bỏ qua ngoặc kép và cắt ô ở những chỗ đó.
//! - **Có trần:** cả file dựng trong bộ nhớ, nên quá [`ROWS_MAX`] bài hay [`BYTES_MAX`] thì từ chối và nhắc lọc theo ngày,
//!   thay vì lặng lẽ cắt bớt.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Handle, InTenant, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::forms::answers::as_text;
use crate::forms::entity::{FormRow, SubmissionRow, VersionRow, from_json};
use crate::forms::fields::Field;
use crate::forms::inbox::{BATCH, check_status, load_definitions, with_status};
use crate::forms::service::FormService;
use crate::permissions::FORMS_EXPORT;

const ROWS_MAX: i64 = 5_000;
const BYTES_MAX: usize = 32 * 1024 * 1024;

/// Bài nào vào file.
#[derive(Debug, Clone, Default)]
pub(crate) struct ExportFilter {
    pub status: Option<String>,
    /// Gửi từ lúc này (kể cả).
    pub from: Option<Timestamp>,
    /// Gửi trước lúc này (không kể).
    pub to: Option<Timestamp>,
}

impl FormService {
    /// File CSV các bài gửi của form (cũ trước), và khoá của form để đặt tên file.
    pub(crate) async fn export_csv(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        form_id: Uuid,
        filter: &ExportFilter,
    ) -> Result<(String, Vec<u8>), Error> {
        let status =
            filter.status.as_deref().map(|status| check_status(status, "status")).transpose()?;
        let read = tenant.db().read_latest();
        let form = self.readable_form(principal, &read, &FORMS_EXPORT, form_id).await?;
        let wanted = || -> Cond<SubmissionRow> {
            let mut wanted =
                Cond::all().with(SubmissionRow::FORM_ID.eq(form_id)).with(with_status(status));
            if let Some(from) = filter.from {
                wanted = wanted.with(SubmissionRow::CREATED_AT.gte(from));
            }
            if let Some(to) = filter.to {
                wanted = wanted.with(SubmissionRow::CREATED_AT.lt(to));
            }
            wanted
        };
        if read.find::<SubmissionRow>().filter(wanted()).count().await? > ROWS_MAX {
            return Err(too_large());
        }
        // Ghi nhật ký TRƯỚC khi đọc: xuất hỏng giữa chừng thì thừa một dòng nhật ký, không bao giờ thiếu.
        self.reads
            .record(tenant, principal, "engage", "engage.form_export", &[form_id], &["answers"])
            .await?;
        let columns = columns(&read, &form).await?;
        // BOM: Excel nhận ra UTF-8, không thì chữ có dấu hiện sai.
        let mut file = String::from("\u{feff}");
        let fixed = ["submission_id", "sent_at", "status", "fields_version", "locale", "page_url"];
        line(&mut file, fixed.into_iter().chain(columns.iter().map(String::as_str)));
        let mut after = Uuid::nil();
        loop {
            let rows = read
                .find::<SubmissionRow>()
                .filter(wanted())
                .filter(SubmissionRow::ID.gt(after))
                .order_asc(SubmissionRow::ID)
                .limit(BATCH)
                .all()
                .await?;
            let Some(last) = rows.last() else { break };
            after = last.id;
            for submission in load_definitions(&read, rows).await? {
                let row = &submission.row;
                let mut cells = vec![
                    row.id.to_string(),
                    row.created_at.to_rfc3339(),
                    row.status.clone(),
                    row.form_version.to_string(),
                    row.locale.clone(),
                    row.page_url.clone().unwrap_or_default(),
                ];
                cells.extend(
                    columns
                        .iter()
                        .map(|key| submission.answers.get(key).map(as_text).unwrap_or_default()),
                );
                line(&mut file, cells.iter().map(String::as_str));
                if file.len() > BYTES_MAX {
                    return Err(too_large());
                }
            }
        }
        Ok((form.key, file.into_bytes()))
    }
}

/// Khoá của mọi trường từng có trong form: phiên bản mới nhất trước, rồi trường chỉ có ở bản cũ.
async fn columns<D: Handle<Access = InTenant>>(
    db: &D,
    form: &FormRow,
) -> Result<Vec<String>, Error> {
    let mut keys = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut before = i32::MAX;
    // Từng đoạn một: form sửa nhiều lần thì không nạp mọi phiên bản cùng lúc.
    loop {
        let versions = db
            .find::<VersionRow>()
            .filter(VersionRow::FORM_ID.eq(form.id))
            .filter(VersionRow::VERSION.lt(before))
            .order_desc(VersionRow::VERSION)
            .limit(50)
            .all()
            .await?;
        let Some(last) = versions.last() else { break };
        before = last.version;
        for version in &versions {
            for field in from_json::<Vec<Field>>(&version.fields)? {
                if seen.insert(field.key.clone()) {
                    keys.push(field.key);
                }
            }
        }
    }
    Ok(keys)
}

fn too_large() -> Error {
    Error::conflict(
        "engage.form_export_too_large",
        "There are too many submissions for one file (at most {max}). Export them in parts with `from` and `to`.",
    )
    .with_param("max", ROWS_MAX)
}

/// Ghi một dòng CSV (RFC 4180): mọi ô trong ngoặc kép.
fn line<'a>(file: &mut String, cells: impl Iterator<Item = &'a str>) {
    for (index, cell) in cells.enumerate() {
        if index > 0 {
            file.push(',');
        }
        file.push('"');
        // Đang ở chỗ một bảng tính có thể coi là đầu ô (khoảng trắng hay ngoặc kép đứng trước không đổi điều đó).
        let mut at_start = true;
        for c in cell.chars() {
            let runs = matches!(c, '=' | '+' | '-' | '@' | '＝' | '＋' | '－' | '＠');
            if at_start && (runs || (matches!(c, '\t' | '\r') && file.ends_with('"'))) {
                file.push('\'');
            }
            at_start = matches!(c, ';' | '\t' | '\r' | '\n')
                || (at_start && (c.is_whitespace() || matches!(c, '"' | '\'')));
            file.push(c);
            if c == '"' {
                file.push('"');
            }
        }
        file.push('"');
    }
    file.push_str("\r\n");
}

#[cfg(test)]
mod tests {
    use super::line;

    #[test]
    fn o_giong_cong_thuc_bi_chan() {
        for (cell, written) in [
            ("=1+1", "'=1+1"),
            ("+84901", "'+84901"),
            ("-5", "'-5"),
            ("@SUM(A1)", "'@SUM(A1)"),
            ("\tx", "'\tx"),
            ("＝1", "'＝1"),
            ("a=b - c", "a=b - c"),
            ("say \"hi\"", "say \"\"hi\"\""),
            ("x\ny", "x\ny"),
            // Bảng tính cắt ô ở `;`, tab hay xuống dòng: chỗ đó cũng là đầu ô.
            ("a;=1", "a;'=1"),
            ("a; \"=1", "a; \"\"'=1"),
            ("a\t@x", "a\t'@x"),
            ("a\n  +1", "a\n  '+1"),
        ] {
            let mut file = String::new();
            line(&mut file, ["id", cell].into_iter());
            assert_eq!(file, format!("\"id\",\"{written}\"\r\n"), "{cell:?}");
        }
    }
}
