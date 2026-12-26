//! File CSV trong một request: đọc (RFC 4180, dấu `,` hay `;`, có hay không có BOM) và ghi (chặn công thức bảng tính). Chữ của một ô trong file xuất
//! qua khung của core: [`exported`].
//!
//! Câu lỗi ở lại module: [`Table::read`] trả [`Problem`], module đổi thành `FieldError` với bản dịch của nó.

/// Excel và các bảng tính khác hiểu một ô (hay một đoạn sau `;`, tab, xuống dòng khi dùng dấu phân cách khác) bắt đầu bằng ký tự này là công
/// thức. Cả dạng toàn chiều rộng.
const TRIGGERS: [char; 8] = ['=', '+', '-', '@', '＝', '＋', '－', '＠'];
/// Chỗ một bảng tính có thể coi là đầu ô mới.
const BREAKS: [char; 4] = [';', '\t', '\n', '\r'];
/// Dấu thứ tự byte: Excel cần nó để đọc đúng tiếng Việt.
const BOM: char = '\u{feff}';

/// Đoạn này chạy như công thức, kể cả khi trước nó có khoảng trắng, ngoặc kép, dấu `'` hay ký tự vô hình.
fn runs(segment: &str) -> bool {
    segment
        .trim_start_matches(|c: char| {
            c.is_whitespace() || matches!(c, '"' | '\'' | '\u{200b}' | BOM)
        })
        .starts_with(TRIGGERS)
}

/// Ô mở đầu bằng tab hay CR (có thể sau các dấu `'`): bảng tính cũng coi là công thức.
fn leads_with_tab(text: &str) -> bool {
    text.trim_start_matches('\'').starts_with(['\t', '\r'])
}

/// Thêm `'` trước mọi đoạn chạy được. Đảo ngược được bằng [`unguard`]: xuất rồi nhập lại không đổi chữ.
fn guard(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    if leads_with_tab(text) {
        out.push('\'');
    }
    for segment in text.split_inclusive(BREAKS) {
        if runs(segment) {
            out.push('\'');
        }
        out.push_str(segment);
    }
    out
}

/// Core có coi `text` là công thức ở đầu ô không (`autoxide_kernel`, `ops/imports/csv.rs`): hẹp hơn [`runs`], không nhìn qua dấu ngoặc kép.
fn guarded_by_core(text: &str) -> bool {
    let bare = text.trim_start_matches('\'');
    let blank = |c: char| c.is_whitespace() || matches!(c, '\u{200b}' | BOM);
    bare.starts_with(['\t', '\r']) || bare.trim_start_matches(blank).starts_with(TRIGGERS)
}

/// Chữ `text` để đưa vào một ô của khung xuất của core (`ExportRow::with`). Core chỉ chặn công thức ở ĐẦU ô; ở đây chặn thêm đoạn sau `;`, tab, xuống dòng:
/// Excel tiếng Việt tách cột ở `;`. Dấu mà core sẽ tự thêm thì để core thêm, nên ô trong file giống hệt ô của [`line`] và nhập lại không đổi chữ.
pub fn exported(text: &str) -> String {
    let guarded = guard(text);
    match guarded.strip_prefix('\'') {
        Some(rest) if guarded_by_core(rest) => rest.to_owned(),
        _ => guarded,
    }
}

/// Bỏ đúng các dấu `'` mà [`guard`] thêm vào.
fn unguard(text: &str) -> String {
    let text = match text.strip_prefix('\'') {
        Some(rest) if leads_with_tab(rest) => rest,
        _ => text,
    };
    let segments = text.split_inclusive(BREAKS).map(|segment| match segment.strip_prefix('\'') {
        Some(rest) if runs(rest) => rest,
        _ => segment,
    });
    segments.collect()
}

/// File mới: BOM và dòng tên cột.
pub fn start(columns: &[&str]) -> String {
    let mut file = String::from(BOM);
    line(&mut file, columns);
    file
}

/// Thêm một dòng (CRLF): mọi ô chặn công thức rồi đặt trong ngoặc kép.
pub fn line<S: AsRef<str>>(file: &mut String, cells: &[S]) {
    for (index, cell) in cells.iter().enumerate() {
        if index > 0 {
            file.push(',');
        }
        file.push('"');
        file.push_str(&guard(cell.as_ref()).replace('"', "\"\""));
        file.push('"');
    }
    file.push_str("\r\n");
}

/// Vì sao không đọc được cả file. Số dòng là số dòng trong file, từ 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// Ô ở dòng này mở ngoặc kép mà không đóng.
    OpenQuote(usize),
    /// Dòng đầu thiếu cột bắt buộc, có cột lạ, hay nêu một cột hai lần.
    Columns,
    /// Dòng này có nhiều ô hơn số cột.
    TooManyCells(usize),
    /// Nhiều dòng dữ liệu hơn mức cho phép.
    TooManyRows,
}

/// Một file đã đọc: tên cột ở dòng đầu, rồi các dòng dữ liệu. Dòng trống bị bỏ.
#[derive(Debug)]
pub struct Table {
    columns: Vec<String>,
    rows: Vec<(usize, Vec<String>)>,
}

/// Một dòng dữ liệu.
#[derive(Debug, Clone, Copy)]
pub struct Row<'a> {
    table: &'a Table,
    number: usize,
    cells: &'a [String],
}

impl Table {
    /// Đọc `text`. Bộ nhớ và thời gian có trần theo `max` và số cột của `known`: file là thứ người ngoài đưa vào. Cột phải nằm trong `known`, đủ mọi cột của `required`; tối đa `max` dòng dữ liệu.
    pub fn read(
        text: &str,
        known: &[&str],
        required: &[&str],
        max: usize,
    ) -> Result<Table, Problem> {
        let mut rows = split(text, known.len(), max)?.into_iter();
        let columns: Vec<String> = rows
            .next()
            .map(|(_, cells)| cells.iter().map(|cell| cell.trim().to_lowercase()).collect())
            .unwrap_or_default();
        let repeated = (1..columns.len()).any(|at| columns[..at].contains(&columns[at]));
        let unknown = columns.iter().any(|name| !known.contains(&name.as_str()));
        let missing = required.iter().any(|name| !columns.iter().any(|column| column == name));
        if repeated || unknown || missing {
            return Err(Problem::Columns);
        }
        let rows: Vec<_> = rows.collect();
        if let Some((number, _)) = rows.iter().find(|(_, cells)| cells.len() > columns.len()) {
            return Err(Problem::TooManyCells(*number));
        }
        Ok(Table { columns, rows })
    }

    pub fn rows(&self) -> impl Iterator<Item = Row<'_>> {
        self.rows.iter().map(|(number, cells)| Row { table: self, number: *number, cells })
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}

impl Row<'_> {
    /// Số dòng trong file nơi nó bắt đầu, từ 1.
    pub fn number(&self) -> usize {
        self.number
    }

    /// Chữ của ô ở cột `column`, đã gỡ dấu chặn công thức. `None`: không có cột, hay ô trống.
    pub fn cell(&self, column: &str) -> Option<String> {
        let at = self.table.columns.iter().position(|name| name == column)?;
        // Gỡ dấu chặn trước khi cắt khoảng trắng: `'\t…` mà cắt trước thì mất dấu để nhận ra.
        let text = unguard(self.cells.get(at)?);
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    }
}

/// Dấu phân cách của file: Excel tiếng Việt lưu bằng `;`. Xét dòng tên cột, nơi không ô nào chứa hai dấu này.
fn separator(text: &str) -> char {
    let header = text.lines().next().unwrap_or_default();
    if !header.contains(',') && header.contains(';') { ';' } else { ',' }
}

/// Các dòng của file, mỗi dòng kèm số dòng nơi nó bắt đầu. Dừng ngay khi một dòng quá `cells` ô hay file quá `max` dòng dữ liệu: file cố ý toàn dấu
/// phân cách không tốn hơn một file thường.
fn split(text: &str, cells: usize, max: usize) -> Result<Vec<(usize, Vec<String>)>, Problem> {
    let text = text.strip_prefix(BOM).unwrap_or(text);
    let separator = separator(text);
    let mut rows = Vec::new();
    let (mut row, mut cell) = (Vec::new(), String::new());
    let (mut line, mut first, mut quoted) = (1, 1, None);
    // Ô đang đọc mới chỉ có khoảng trắng. Nhớ lại chứ không xem lại cả ô ở mỗi dấu ngoặc kép.
    let mut blank = true;
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        // Excel cho Mac lưu mỗi dòng chỉ một CR; CRLF tính một lần, ở LF.
        if character == '\n' || (character == '\r' && characters.peek() != Some(&'\n')) {
            line += 1;
        }
        if quoted.is_some() {
            match character {
                '"' if characters.peek() == Some(&'"') => {
                    characters.next();
                    cell.push('"');
                }
                '"' => quoted = None,
                other => cell.push(other),
            }
            continue;
        }
        match character {
            '"' if blank => {
                cell.clear();
                quoted = Some(line);
                blank = false;
            }
            other if other == separator => {
                row.push(std::mem::take(&mut cell));
                blank = true;
                // Còn ít nhất một ô nữa sau dấu phân cách này.
                if row.len() >= cells {
                    return Err(if rows.is_empty() {
                        Problem::Columns
                    } else {
                        Problem::TooManyCells(first)
                    });
                }
            }
            '\r' if characters.peek() == Some(&'\n') => {}
            '\n' | '\r' => {
                row.push(std::mem::take(&mut cell));
                keep(&mut rows, first, std::mem::take(&mut row));
                (first, blank) = (line, true);
                // Dòng đầu là tên cột.
                if rows.len() > max + 1 {
                    return Err(Problem::TooManyRows);
                }
            }
            other => {
                blank &= other.is_whitespace();
                cell.push(other);
            }
        }
    }
    if let Some(line) = quoted {
        return Err(Problem::OpenQuote(line));
    }
    row.push(cell);
    keep(&mut rows, first, row);
    if rows.len() > max + 1 {
        return Err(Problem::TooManyRows);
    }
    Ok(rows)
}

fn keep(rows: &mut Vec<(usize, Vec<String>)>, line: usize, row: Vec<String>) {
    if row.iter().any(|cell| !cell.trim().is_empty()) {
        rows.push((line, row));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COLUMNS: [&str; 2] = ["email", "name"];

    fn read(text: &str) -> Result<Table, Problem> {
        Table::read(text, &COLUMNS, &["email"], 3)
    }

    #[test]
    fn chan_cong_thuc_va_go_lai_duoc() {
        for (raw, written) in [
            ("=1+1", "'=1+1"),
            ("+84901", "'+84901"),
            ("-5", "'-5"),
            ("@SUM(A1)", "'@SUM(A1)"),
            ("\t=x", "'\t'=x"),
            ("＝1", "'＝1"),
            ("'=1", "''=1"),
            ("  \"=1", "'  \"=1"),
            ("'\"=1", "''\"=1"),
            ("''=1", "'''=1"),
            ("a;=1", "a;'=1"),
            ("a\n  +1", "a\n'  +1"),
            ("a=b - c", "a=b - c"),
            ("'nháy đơn", "'nháy đơn"),
            ("", ""),
        ] {
            assert_eq!(guard(raw), written, "{raw:?}");
            assert_eq!(unguard(written), raw, "{written:?}");
            // Qua khung xuất của core (thêm một dấu khi đầu ô là công thức): đúng ô đó, không thừa không thiếu dấu nào.
            let cell = exported(raw);
            let cell = if guarded_by_core(&cell) { format!("'{cell}") } else { cell };
            assert_eq!(cell, written, "{raw:?}");
        }
    }

    #[test]
    fn ghi_roi_doc_lai_dung_chu_va_so_dong() {
        let mut file = start(&COLUMNS);
        line(&mut file, &["a@example.com", "=1, \"x\"\ny"]);
        file.push_str("\r\n");
        line(&mut file, &["b@example.com", ""]);
        let table = read(&file).unwrap();
        let rows: Vec<_> =
            table.rows().map(|row| (row.number(), row.cell("email"), row.cell("name"))).collect();
        let text = |text: &str| Some(text.to_owned());
        assert_eq!(
            rows,
            [(2, text("a@example.com"), text("=1, \"x\"\ny")), (5, text("b@example.com"), None)]
        );
    }

    #[test]
    fn dau_cham_phay_va_ten_cot_hoa_thuong() {
        let table = read("Name;EMAIL\nTrần, An;a@example.com").unwrap();
        let row = table.rows().next().unwrap();
        assert_eq!(row.cell("name").as_deref(), Some("Trần, An"));
        assert_eq!(row.cell("email").as_deref(), Some("a@example.com"));
        assert_eq!(row.cell("la"), None);
        let numbers =
            |text: &str| read(text).unwrap().rows().map(|row| row.number()).collect::<Vec<_>>();
        assert_eq!(numbers("email\ra@example.com\rb@example.com"), [2, 3]);
        assert_eq!(numbers("email\r\na@example.com\r\nb@example.com"), [2, 3]);
    }

    #[test]
    fn file_sai_thi_noi_sai_gi() {
        for (file, problem) in [
            ("", Problem::Columns),
            ("name\nx", Problem::Columns),
            ("email,phone\nx,y", Problem::Columns),
            ("email,email\nx,y", Problem::Columns),
            ("email\n\"x", Problem::OpenQuote(2)),
            ("email\nx\ny,z", Problem::TooManyCells(3)),
            ("email\n1\n2\n3\n4", Problem::TooManyRows),
        ] {
            assert_eq!(read(file).unwrap_err(), problem, "{file:?}");
        }
        assert_eq!(read("email\n1\n2\n3\n\n").unwrap().len(), 3);
        // Vài MB dấu phân cách hay tên cột lạ: từ chối ngay, không so từng cặp tên cột, không tách hết.
        let names: String = (0..500_000).map(|n| format!("c{n},")).collect();
        assert_eq!(read(&names).unwrap_err(), Problem::Columns);
        // Khoảng trắng rồi rất nhiều ngoặc kép trong một ô không mở ngoặc.
        let quotes = format!("email\n{}a{}", " ".repeat(1_000_000), "\"".repeat(1_000_000));
        assert_eq!(read(&quotes).unwrap().len(), 1);
        assert_eq!(
            read("email\n  \"a,b\"").unwrap().rows().next().unwrap().cell("email").unwrap(),
            "a,b"
        );
        let commas = ",".repeat(5_000_000);
        assert_eq!(read(&format!("email\n{commas}")).unwrap_err(), Problem::TooManyCells(2));
        assert!(read("email\n").unwrap().is_empty());
    }
}
