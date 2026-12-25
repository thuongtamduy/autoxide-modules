//! Được bán hay chưa: "vì sao chưa bán được", giữ điều kiện trong lúc sửa, và job đầu ngày ngừng bán thứ không còn đạt.
//!
//! - Quy tắc nào áp dụng: `rules/applied.rs`. Đạt hay chưa: `evaluate.rs`, một hàm thuần. Mọi đường mở bán hỏi
//!   `products::missing_for_sale`, hàm đó hỏi `evaluate`.
//! - `figures.rs`: số liệu tổng quan của core.
//! - `notice.rs`: báo cho người của cửa hàng, gộp theo nút, qua module `notifications` của core nếu có.
//! - `check.rs`, `job.rs`: mỗi đầu ngày (giờ Việt Nam) xét mọi hàng đang bán của từng khách; `entity::SaleIssue` nhớ đã báo gì.

mod check;
pub(crate) mod entity;
pub(crate) mod evaluate;
mod events;
mod figures;
pub(crate) mod guide;
mod http;
pub(crate) mod job;
pub(crate) mod notice;
mod report;
#[cfg(test)]
pub(crate) mod tests;
mod tools;

use std::collections::HashSet;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, RecordInfo, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::figures::FigureSource;
use autoxide_kernel::module::{Manifest, StartContext};
use autoxide_kernel::time::{Date, Timestamp};

use crate::Core;
use crate::ai_label::{is_person, owns};
use crate::config::Shop;
use crate::documents::entity::Document;
use crate::entity::Category;
use crate::options;
use crate::products::ProductFull;
use crate::products_edit::Work;
use crate::rules::applied::{self, Conditions};
use crate::rules::pack;
use crate::tree;
use entity::{IssueProblem, PAUSED, SaleIssue};

/// Khai thêm vào manifest: record, event, lịch job.
pub(crate) fn declare(manifest: Manifest) -> Manifest {
    manifest
        .records([RecordInfo::of::<SaleIssue>()])
        .events(events::all())
        .schedules([job::schedule()])
}

/// Đăng ký route, tool MCP, job.
pub(crate) fn start(context: &mut StartContext<'_>, core: &Core) -> Result<(), Error> {
    guide::all()?;
    context.contribute::<dyn FigureSource>(Arc::new(figures::Stopped))?;
    context.contribute::<dyn FigureSource>(Arc::new(figures::AtRisk))?;
    context.job(job::start_day(context.kernel()?))?;
    let jobs = context.kernel()?;
    let notices = notice::start(context)?;
    context.job(job::check(core.products.clone(), jobs, notices))?;
    context.tools(tools::all(&core.products))?;
    context.routes(http::routes(core.products.clone()))
}

/// Một người đang tự tay làm. Chặt hơn [`is_person`]: API key loại người là một chương trình chạy thay họ, không ai nhìn từng lệnh của nó,
/// mà điều khai ở đây là lời cam đoan trước pháp luật.
pub(crate) fn answers_for_it(principal: &Principal) -> bool {
    is_person(principal) && principal.api_key_id().is_none()
}

/// Việc phải do một người làm: họ chịu trách nhiệm về điều họ khai.
pub(crate) fn require_person(principal: &Principal) -> Result<(), Error> {
    if answers_for_it(principal) {
        return Ok(());
    }
    Err(Error::forbidden(
        "catalog.person_required",
        "A person has to do this: it states something about the goods that someone answers for. An agent may prepare it, \
         not decide it.",
    ))
}

/// Điều kiện của `full` trong transaction đang giữ khoá sản phẩm. `opening`: giữ luôn khoá chia sẻ các giấy tờ dựa vào, để không ai thôi
/// dùng hay sửa hạn của chúng giữa lúc xét và lúc mở bán. `placed`: hàng đang bán vừa đổi danh mục hay loại.
pub(crate) async fn held(
    work: &Work<'_>,
    full: &ProductFull,
    opening: bool,
    placed: bool,
) -> Result<Conditions, Error> {
    if opening || placed {
        // Lệnh xếp nhóm, dời, xoá danh mục kiểm hàng ĐANG bán bên trong: hai bên phải lần lượt, không thì mỗi bên thấy bản cũ của bên kia.
        let above = tree::with_ancestors(work.transaction, full.category_ids.iter().copied());
        let above = above.await?.into_keys();
        let find = work.transaction.find::<Category>().filter(Category::ID.is_in(above));
        find.order_asc(Category::ID).for_share().all().await?;
    }
    let mut conditions = applied::one(work.transaction, work.tenant, work.shop, full).await?;
    if opening && !conditions.documents.is_empty() {
        let ids: Vec<_> = conditions.documents.iter().map(|one| one.id).collect();
        let find = work.transaction.find::<Document>().filter(Document::ID.is_in(ids));
        conditions.documents = find.order_asc(Document::ID).for_share().all().await?;
    }
    Ok(conditions)
}

/// Không còn gì phải báo cho `full`, tới hết khoảng báo trước.
pub(crate) fn clear(shop: &Shop, full: &ProductFull, conditions: &Conditions) -> bool {
    evaluate::problems(full, conditions, horizon(shop, conditions.today)).is_empty()
}

/// Ngày cuối của khoảng báo trước.
pub(crate) fn horizon(shop: &Shop, today: Date) -> Date {
    today.checked_add_days(shop.notice_days).unwrap_or(today)
}

/// Bên không phải người không được đưa sản phẩm ra khỏi một quy tắc đang áp cho nó bằng cách đổi danh mục hay loại hàng: xếp hàng vào
/// đâu là lời khai của người bán. Bản nháp của chính nó thì được: nó tạo lại một cái khác cũng thế.
pub(crate) async fn ensure_not_escaping(
    work: &Work<'_>,
    before: &ProductFull,
    after: &ProductFull,
) -> Result<(), Error> {
    let same =
        before.category_ids == after.category_ids && before.product.kind == after.product.kind;
    let own_draft =
        before.product.first_active_at.is_none() && owns(work.principal, &before.product);
    if same || own_draft || answers_for_it(work.principal) {
        return Ok(());
    }
    let (before, after) =
        (held(work, before, false, false).await?, held(work, after, false, false).await?);
    let kept: HashSet<&str> = after.duties.iter().map(|duty| duty.code.as_str()).collect();
    // Được xếp vào một nhóm nhãn thì thôi bị đòi xếp nhóm: đó không phải là trốn.
    let classification = pack::law()?.classification.code.as_str();
    let mut codes = before.duties.iter().map(|duty| duty.code.as_str());
    if codes.any(|code| code != classification && !kept.contains(code)) {
        return require_person(work.principal);
    }
    Ok(())
}

/// Đặt hay bỏ lý do miễn ghi nhãn.
pub(crate) fn exempt(
    principal: &Principal,
    full: &mut ProductFull,
    reason: Option<String>,
) -> Result<(), Error> {
    require_person(principal)?;
    if let Some(code) = &reason
        && pack::law()?.exemption(code).is_none()
    {
        return Err(Error::validation(vec![FieldError::new(
            "reason",
            "not_found",
            "must be a reason of the law pack, by its code",
        )]));
    }
    full.product.label_exemption = reason;
    Ok(())
}

/// Sau khi sửa từ `before` thành `after`: bỏ cảnh báo khi sản phẩm vừa mở bán, vừa được người bán ngừng, hay không còn gì phải báo. Thứ nào
/// hết bị đòi mà chưa từng được bổ sung thì nhớ lại, để hạn bổ sung không tính lại từ đầu (`entity::PAUSED`).
pub(crate) async fn settled(
    transaction: &TenantTx,
    before: &ProductFull,
    after: &ProductFull,
    conditions: &Conditions,
    clear: bool,
) -> Result<(), Error> {
    if before.product.status == after.product.status && !clear {
        return Ok(());
    }
    let of_product = || SaleIssue::PRODUCT_ID.eq(after.product.id);
    let Some(known) = transaction.find::<SaleIssue>().filter(of_product()).one().await? else {
        return Ok(());
    };
    transaction.delete::<SaleIssue>().filter(of_product()).exec().await?;
    let problems: Vec<IssueProblem> = options::from_json(&known.problems)?;
    let left = check::unmet(&problems, after, conditions);
    if left.is_empty() {
        return Ok(());
    }
    let paused = SaleIssue {
        state: PAUSED.to_owned(),
        stop_on: conditions.today,
        problems: options::to_json(&left)?,
        reason: None,
        notice_id: None,
        updated_at: Timestamp::now(),
        ..known
    };
    transaction.insert(paused).exec().await?;
    Ok(())
}
