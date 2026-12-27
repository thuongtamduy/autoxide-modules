//! "Vì sao chưa bán được": mọi thứ còn thiếu của một sản phẩm trong một lần trả lời, kèm căn cứ và cách sửa. Và danh sách hàng đang bán
//! sắp bị ngừng hay vừa bị ngừng.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use super::entity::{PAUSED, SaleIssue};
use super::evaluate::{self, Problem};
use super::horizon;
use crate::ai_label::AiLabel;
use crate::entity::Product;
use crate::permissions::CATALOG_READ;
use crate::products::{
    Missing, ProductFull, ProductService, assemble_one, basics_missing, not_found,
};
use crate::rules::applied::{self, Conditions, Duty};
use crate::rules::pack::Require;
use crate::{scope, variants_label};

/// "Không có cột chủ" cho `Principal::scope`.
const NO_OWNER: Option<Col<SaleIssue, Uuid>> = None;

/// Kết quả xét một sản phẩm.
pub(crate) struct Report {
    pub full: ProductFull,
    pub conditions: Conditions,
    /// Thiếu ngay hôm nay, phần không phụ thuộc quy tắc nào.
    pub basics: Vec<Missing>,
    /// Thiếu theo quy tắc: hôm nay, và trong khoảng báo trước.
    pub problems: Vec<Problem>,
    /// Có chữ do AI viết: phải do một người mở bán.
    pub needs_person: bool,
    pub issue: Option<SaleIssue>,
}

impl Report {
    /// Mở bán bây giờ có được không (do một người).
    pub(crate) fn ready(&self) -> bool {
        self.basics.is_empty() && !self.problems.iter().any(|one| self.now(one))
    }

    pub(crate) fn now(&self, problem: &Problem) -> bool {
        problem.from <= self.conditions.today
    }

    /// Nội dung nhãn chỉ bắt buộc khi hàng có nó, mà chưa điền.
    pub(crate) fn advice(&self) -> impl Iterator<Item = &applied::Advice> {
        let filled = |code: &String| {
            let mut values = self.full.attributes.iter();
            values.any(|value| value.row.code == *code && evaluate::says_something(value))
                || variants_label::all_state(&self.full, code)
        };
        let open =
            move |one: &&applied::Advice| one.fields.is_empty() || !one.fields.iter().all(filled);
        self.conditions.advice.iter().filter(open)
    }

    /// Các điều đang áp dụng mà không cản việc bán: câu phải hiện, tuổi, cách trả tiền, số lượng.
    pub(crate) fn standing(&self) -> impl Iterator<Item = &Duty> {
        let today = self.conditions.today;
        self.conditions.duties.iter().filter(move |duty| {
            let kind = matches!(
                duty.require,
                Require::Statement { .. }
                    | Require::MinAge { .. }
                    | Require::AgeDeclaration
                    | Require::NoCash
                    | Require::MaxPerOrder { .. }
            );
            kind && duty.applies_on(today)
        })
    }
}

impl ProductService {
    /// Xét sản phẩm `id` như thể mở bán ngay bây giờ. Chỉ đọc.
    pub(crate) async fn sale_report(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Report, Error> {
        let shop = self.shops.of(tenant).await?;
        // Người vừa điền xong hỏi lại ngay: đọc bản mới nhất.
        let read = tenant.db().read_latest();
        let found = read.find::<Product>().filter(Product::ID.eq(id)).one().await?;
        let product = found.ok_or_else(|| not_found(id))?;
        scope::read(principal, &read, product.org_id, || not_found(id)).await?;
        let full = assemble_one(&read, product).await?;
        let conditions = applied::one(&read, tenant, &shop, &full).await?;
        let problems = evaluate::problems(&full, &conditions, horizon(&shop, conditions.today));
        let find = read.find::<SaleIssue>().filter(SaleIssue::PRODUCT_ID.eq(id));
        let issue = find.filter(SaleIssue::STATE.ne(PAUSED.to_owned())).one().await?;
        let generated = |label: &str| AiLabel::stored(label) == AiLabel::Generated;
        Ok(Report {
            basics: basics_missing(&full, shop.currency),
            needs_person: !full.is_active()
                && full.texts.iter().any(|text| generated(&text.ai_label)),
            full,
            conditions,
            problems,
            issue,
        })
    }

    /// Một trang hàng sắp bị ngừng bán hay đã bị ngừng vì quy tắc, mới ghi trước. `state`: chỉ một trong hai; `org`: chỉ hàng của
    /// đúng nút đó.
    pub(crate) async fn sale_issues(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        state: Option<&'static str>,
        org: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<SaleIssue>, Error> {
        let scope = principal.scope(&CATALOG_READ, SaleIssue::ORG_ID, NO_OWNER)?;
        let read = tenant.db().read();
        let shown = SaleIssue::STATE.ne(PAUSED.to_owned());
        let mut find = read.find::<SaleIssue>().filter(scope).filter(shown);
        if let Some(state) = state {
            find = find.filter(SaleIssue::STATE.eq(state.to_owned()));
        }
        // Chỉ thu hẹp thêm: nút ngoài phạm vi của người gọi thì trang rỗng.
        if let Some(org) = org {
            find = find.filter(SaleIssue::ORG_ID.eq(org));
        }
        find.page(SaleIssue::ID, page).await
    }
}
