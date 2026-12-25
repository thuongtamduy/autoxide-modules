//! Xuất từ khoá của cửa hàng ra CSV qua khung xuất của core (`POST /api/v1/kernel/exports`, tool `kernel.create_export`): chạy nền, chỉ người đã yêu cầu tải
//! được file. Core lo file, hạn xoá, nhật ký. Tên cột là tên cột của `POST /moderation/keywords/import`, nên file nhập lại được.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::exports::{ExportColumn, ExportContext, ExportHandler, ExportRow, Exporter};
use autoxide_kernel::imports::ColumnKind;
use autoxide_kernel::pagination::{Page, PageRequest};

use crate::permissions::MODERATION_READ;
use crate::service::ModerationService;

const COLUMNS: [ExportColumn; 5] = [
    ExportColumn::text("phrase", "The words that are looked for."),
    ExportColumn::text("group", "Code of the group of default keywords whose advice it uses."),
    ExportColumn::new(
        "accents",
        ColumnKind::Boolean,
        "Whether a text written with diacritics must have the same ones.",
    ),
    ExportColumn::text("except", "Harmless phrases with the keyword in them, separated by `|`."),
    ExportColumn::new("enabled", ColumnKind::Boolean, "Whether it is looked for."),
];

pub(crate) const KEYWORDS: Exporter = Exporter::new(
    "moderation.keywords",
    "The keywords the shop added, A to Z. Needs the permission for the whole tenant: held for a branch only, the export fails. `POST /moderation/keywords/import` reads the file back.",
    MODERATION_READ.permission(),
    &COLUMNS,
);

pub(crate) struct KeywordsExport(pub(crate) Arc<ModerationService>);

#[autoxide_kernel::async_trait]
impl ExportHandler for KeywordsExport {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        let Page { data, pagination } =
            self.0.list_keywords(context.tenant(), context.principal(), page).await?;
        let rows = data.into_iter().map(|row| {
            // Từ khoá và cụm loại trừ không bao giờ chứa `|` (`keywords::phrase`).
            let except = row.except()?.join("|");
            Ok(ExportRow::new()
                .with("phrase", row.phrase)
                .with("group", row.group_code)
                .with("accents", row.match_accents)
                .with("except", except)
                .with("enabled", row.enabled))
        });
        Ok(Page { data: rows.collect::<Result<_, Error>>()?, pagination })
    }
}
