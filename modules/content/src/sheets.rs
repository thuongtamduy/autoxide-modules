//! Nhập / xuất bài, trang, chuyên mục, thẻ bằng file CSV. Xuất qua khung của core (`export.rs`); nhập như dưới đây.
//!
//! - **Một request, một transaction:** file nằm trong thân request; mọi dòng ghi qua cùng hàm với REST (`entries_write.rs`,
//!   `terms_write.rs`), dòng sau thấy dòng trước; dòng của cha được ghi trước dòng của con ([`parents_first`]). Có dòng sai thì KHÔNG ghi gì, và lỗi nêu từng dòng, từng cột
//!   (`lines.<dòng trong file>.<cột>`). Chạy thử là ghi thật rồi bỏ, nên bắt đúng mọi điều kiện của lệnh ghi.
//! - **Khớp theo địa chỉ** (loại, ngôn ngữ, slug). Ô trống là giữ nguyên; dòng không đổi gì thì không ghi, nên nhập lại cùng một file là
//!   vô hại. File không đăng, không gỡ, không đổi slug đã có, không chuyển website, không dời trang.
//! - Không dùng khung nhập của core: lý do ở `docs/DECISIONS.md`, "Sáu thứ phủ đủ".

mod entries;
mod export;
mod http;
mod terms;
#[cfg(test)]
mod tests;
mod tools;

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Arc;

use autoxide_kernel::access::{Principal, ScopedPermission};
use autoxide_kernel::db::is_unique_violation;
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::tenancy::TenantContext;
use modules_common::csv::{Problem, Row, Table};
use uuid::Uuid;

pub(crate) use export::exporters;

use crate::service::EntryService;
use crate::terms::{ENTRY_TERMS_MAX, TermService};

/// Số dòng tối đa một lần nhập: cả file là một transaction, giữ khoá cây trang / chuyên mục tới hết.
const IMPORT_ROWS_MAX: usize = 500;
/// Thân request nhập tối đa.
const IMPORT_BYTES_MAX: usize = 10 * 1024 * 1024;
/// Số lỗi tối đa một lần báo.
const PROBLEMS_MAX: usize = 100;

pub(crate) struct Sheets {
    entries: Arc<EntryService>,
    terms: Arc<TermService>,
}

/// Đăng ký route và tool MCP.
pub(crate) fn start(
    context: &mut StartContext<'_>,
    entries: &Arc<EntryService>,
    terms: &Arc<TermService>,
) -> Result<(), Error> {
    let sheets = Arc::new(Sheets { entries: entries.clone(), terms: terms.clone() });
    export::start(context, &sheets)?;
    context.tools(tools::all(&sheets))?;
    context.routes(http::routes(sheets))
}

/// Một lần nhập đã (hay sẽ) làm gì, tính theo dòng của file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Imported {
    added: i64,
    changed: i64,
    unchanged: i64,
}

impl Imported {
    fn count(&mut self, done: Done) {
        match done {
            Done::Added => self.added += 1,
            Done::Changed => self.changed += 1,
            Done::Unchanged => self.unchanged += 1,
        }
    }

    fn writes(self) -> bool {
        self.added > 0 || self.changed > 0
    }
}

/// Một dòng đã làm gì.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Done {
    Added,
    Changed,
    Unchanged,
}

/// Lỗi của các dòng.
#[derive(Debug, Default)]
struct Report {
    problems: Vec<FieldError>,
}

impl Report {
    /// Ghi lỗi `error` của dòng `line`. Lỗi không phải của dòng (máy chủ, phải xác nhận lại đăng nhập…) thì trả lại để dừng cả lệnh.
    fn add(&mut self, line: usize, error: Error) -> Result<(), Error> {
        self.problems.extend(located(line, error)?);
        Ok(())
    }

    fn push(&mut self, line: usize, problem: FieldError) {
        self.problems.push(at(line, problem));
    }

    fn full(&self) -> bool {
        self.problems.len() >= PROBLEMS_MAX
    }

    /// Có lỗi thì trả tất cả.
    fn finish(&mut self) -> Result<(), Error> {
        if self.problems.is_empty() {
            return Ok(());
        }
        self.problems.truncate(PROBLEMS_MAX);
        // Dòng được ghi theo thứ tự cha trước con; người đọc lỗi thì đi từ đầu file.
        self.problems.sort_by_key(|problem| {
            let line = problem.field.split('.').nth(1).and_then(|line| line.parse::<usize>().ok());
            line.unwrap_or_default()
        });
        Err(Error::validation(std::mem::take(&mut self.problems)))
    }
}

fn at(line: usize, mut problem: FieldError) -> FieldError {
    problem.field = if problem.field.is_empty() {
        format!("lines.{line}")
    } else {
        format!("lines.{line}.{}", problem.field)
    };
    problem
}

/// Lỗi của service thành lỗi của dòng `line`, gắn vào đúng cột.
fn located(line: usize, error: Error) -> Result<Vec<FieldError>, Error> {
    let of_line = matches!(
        error.kind(),
        ErrorKind::Validation
            | ErrorKind::BadRequest
            | ErrorKind::NotFound
            | ErrorKind::Conflict
            | ErrorKind::Forbidden
    );
    if !of_line || error.code() == "tenant_read_only" {
        return Err(error);
    }
    if error.fields().is_empty() {
        let column = column_of_code(error.code());
        let problem = FieldError::new(column, error.code().to_owned(), "{detail}")
            .with_param("detail", error.message());
        return Ok(vec![at(line, problem)]);
    }
    let fields = error.fields().iter().map(|field| {
        let mut field = field.clone();
        field.field = column_of_field(&field.field).to_owned();
        at(line, field)
    });
    Ok(fields.collect())
}

/// Tên trường của REST thành tên cột.
fn column_of_field(field: &str) -> &str {
    match field {
        "parent_id" => "parent",
        "term_ids" => "categories",
        "translations" => "locale",
        other => other.strip_prefix("translations.").unwrap_or(other),
    }
}

/// Lỗi không nói trường nào thuộc cột nào, theo mã; chuỗi rỗng: cả dòng.
fn column_of_code(code: &str) -> &'static str {
    match code {
        "content.slug_taken"
        | "content.term_slug_taken"
        | "content.slug_is_locale"
        | "content.path_is_prefix"
        | "content.path_in_module" => "slug",
        "content.locale_not_allowed" => "locale",
        "content.tree_too_deep" | "content.term_too_deep" | "content.term_cycle" => "parent",
        "org_required" | "org_frozen" | "org_out_of_scope" => "org_id",
        _ => "",
    }
}

/// Sau lỗi này PostgreSQL không nhận thêm câu nào trong transaction: dừng ở dòng đó.
fn breaks_transaction(error: &Error) -> bool {
    is_unique_violation(error)
        || matches!(error.code(), "content.slug_taken" | "content.term_slug_taken")
}

/// Của nhánh khác hay không được sửa: một câu như nhau, TRƯỚC mọi so sánh, để file không dò được nội dung của nhánh khác.
fn no_access(column: &'static str) -> Error {
    bad(FieldError::new(
        column,
        "no_access",
        "is used by something you cannot change: use another value, or ask someone who manages it",
    ))
}

fn unit_mismatch() -> Error {
    bad(FieldError::new(
        "org_id",
        "unit_mismatch",
        "this belongs to another unit, and a file cannot move it: leave the cell empty",
    ))
}

/// Một lỗi của một dòng. Nhận `FieldError` dựng tại chỗ để luật của core thấy câu chữ (bản dịch).
fn bad(problem: FieldError) -> Error {
    Error::validation(vec![problem])
}

/// Đọc file thành bảng.
fn read(csv: &str, columns: &[&str], key: &'static str) -> Result<Table, Error> {
    let table = Table::read(csv, columns, &[key], IMPORT_ROWS_MAX);
    table.map_err(|problem| {
        bad(match problem {
            Problem::OpenQuote(line) => FieldError::new(
                format!("lines.{line}"),
                "quote",
                "opens a quote that is never closed",
            ),
            Problem::Columns => FieldError::new(
                "lines.1",
                "columns",
                "must name the columns, each once: `{key}`, and any of {columns}",
            )
            .with_param("key", key)
            .with_param("columns", columns.join(", ")),
            Problem::TooManyCells(line) => FieldError::new(
                format!("lines.{line}"),
                "cells",
                "has more cells than the first line has columns",
            ),
            Problem::TooManyRows => {
                FieldError::new("csv", "rows", "has more than {max} rows: split the file")
                    .with_param("max", IMPORT_ROWS_MAX)
            }
        })
    })
}

/// Chữ của ô, gỡ đúng dấu `'` mà khung xuất của core thêm trước chữ bảng tính chạy như công thức: xuất rồi nhập lại không đổi chữ nào.
fn cell(row: &Row<'_>, column: &str) -> Option<String> {
    let raw = row.raw(column)?;
    // Gỡ dấu trước khi cắt khoảng trắng: `'\t…` mà cắt trước thì mất dấu để nhận ra.
    let text = match raw.strip_prefix('\'') {
        Some(rest) if runs_as_formula(rest) => rest,
        _ => raw,
    };
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// Luật của core (`ops/imports/csv.rs`): bỏ các dấu `'` ở đầu rồi, có thể sau khoảng trắng hay ký tự vô hình, gặp một ký tự mở công thức.
fn runs_as_formula(text: &str) -> bool {
    const TRIGGERS: [char; 10] = ['=', '+', '-', '@', '\t', '\r', '＝', '＋', '－', '＠'];
    let bare = text.trim_start_matches('\'');
    let lead = bare
        .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '\u{200b}' | '\u{feff}'));
    bare.starts_with(TRIGGERS) || lead.starts_with(TRIGGERS)
}

/// Xếp dòng của cha trước dòng của con, giữ thứ tự trong file ở mọi chỗ khác: file xuất theo thứ tự tạo, và người dùng sắp lại bảng tính
/// thoải mái. `key`: khoá của dòng; `parent`: khoá của cha mà dòng nêu.
fn parents_first<T, K: Eq + Hash>(
    lines: &mut [T],
    key: impl Fn(&T) -> K,
    parent: impl Fn(&T) -> Option<K>,
) {
    let parents: HashMap<K, K> =
        lines.iter().filter_map(|line| Some((key(line), parent(line)?))).collect();
    // Vòng trong file: trần số bước; lệnh ghi báo lỗi của vòng đó.
    let most = lines.len();
    lines.sort_by_cached_key(|line| {
        std::iter::successors(parents.get(&key(line)), |up| parents.get(*up)).take(most).count()
    });
}

/// Ô mã nút tổ chức.
fn unit_cell(row: &Row<'_>, report: &mut Report) -> Option<Uuid> {
    let cell = cell(row, "org_id")?;
    let unit = Uuid::parse_str(&cell).ok();
    if unit.is_none() {
        let problem = FieldError::new("org_id", "format", "must be the id of a unit (a UUID)");
        report.push(row.number(), problem);
    }
    unit
}

/// Nhiều khoá trong một ô, cách nhau bằng `|`; bỏ khoá lặp. Quá trần của một mục thì dừng ngay: tìm khoá lặp tốn theo bình phương số khoá.
fn keys_cell(row: &Row<'_>, column: &'static str, report: &mut Report) -> Option<Vec<String>> {
    let cell = cell(row, column)?;
    let mut keys: Vec<String> = Vec::new();
    for key in cell.split('|').map(str::trim).filter(|key| !key.is_empty()) {
        if keys.iter().any(|known| known == key) {
            continue;
        }
        if keys.len() == ENTRY_TERMS_MAX {
            let problem = FieldError::new(column, "length", "at most {max} terms per entry");
            report.push(row.number(), problem.with_param("max", ENTRY_TERMS_MAX));
            return None;
        }
        keys.push(key.to_owned());
    }
    Some(keys)
}

/// Nút của thứ mới khi dòng không nêu nút: nút duy nhất người nhập được ghi `permission`. Hỏi trước transaction; lỗi giữ lại để chỉ báo
/// ở dòng thật sự cần nó.
async fn default_unit(
    tenant: &TenantContext,
    principal: &Principal,
    permission: &ScopedPermission,
) -> Result<Result<Uuid, Vec<FieldError>>, Error> {
    match crate::scope::unit_for_new(tenant, principal, permission, None).await {
        Ok(unit) => Ok(Ok(unit)),
        Err(error) if error.fields().is_empty() => Err(error),
        Err(error) => Ok(Err(error.fields().to_vec())),
    }
}
