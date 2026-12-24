//! Nhãn nội dung do AI tạo và quyền `_own` của agent, cùng luật với `content` (`ai_label.rs` ở đó); căn cứ pháp lý:
//! `docs/DECISIONS.md`, mục `content` (Luật 134/2025/QH15 Điều 11, NĐ 142/2026/NĐ-CP Điều 18).
//!
//! - Mỗi ngôn ngữ của sản phẩm và danh mục một nhãn: `none`, `ai_assisted`, `ai_generated`. Bên gọi không phải người, hay gọi qua tool MCP,
//!   mà ghi thứ người đọc thấy ở ngôn ngữ đó (tên, slug, mô tả, SEO, chữ mô tả ảnh, tên tuỳ chọn, thuộc tính kiểu chữ) thì nhãn thành `ai_generated`.
//! - Nâng nhãn: ai sửa được là được. Hạ: một NGƯỜI có `catalog.publish` ở nút đó, không thì 403 `catalog.ai_label_locked`.
//! - Sản phẩm có chữ `ai_generated` chỉ một người mở bán được (409 `catalog.ai_review_required`); họ là người duyệt (`ai_reviewed`).
//!   Agent sửa hàng ĐANG bán thì hiện ngay kèm nhãn, như danh mục và như chuyên mục của `content`: luật đòi thông báo, không đòi duyệt.
//! - `catalog.write_own` / `catalog.delete_own`: chỉ sản phẩm do CHÍNH bên gọi tạo (cùng tài khoản, cùng khoá API, cùng loại bên gọi) và
//!   CHƯA TỪNG mở bán: sửa hàng đã bán là hiện ngay cho người mua, việc đó cần `catalog.write`.

use autoxide_kernel::access::{ActorKind, Decision, Principal, ScopedPermission};
use autoxide_kernel::db::{Executor, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use uuid::Uuid;

use crate::attributes::definitions::Kind;
use crate::entity::{Product, ProductText};
use crate::options::name_in;
use crate::permissions::{
    CATALOG_DELETE, CATALOG_DELETE_OWN, CATALOG_PUBLISH, CATALOG_WRITE, CATALOG_WRITE_OWN,
};
use crate::products::ProductFull;
use crate::products_check::CheckedText;
use crate::scope;

/// Ngôn ngữ mà dòng nhãn hàng mượn khi thiếu: luật đòi nhãn tiếng Việt.
const LABEL_LOCALE: &str = "vi";

/// Thứ tự khai là thứ tự mạnh dần: so sánh được.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum AiLabel {
    None,
    Assisted,
    Generated,
}

impl AiLabel {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            AiLabel::None => "none",
            AiLabel::Assisted => "ai_assisted",
            AiLabel::Generated => "ai_generated",
        }
    }

    /// Giá trị đã lưu. Giá trị lạ coi như `ai_generated`: thà báo thừa còn hơn thiếu nhãn.
    pub(crate) fn stored(raw: &str) -> Self {
        match raw {
            "none" => AiLabel::None,
            "ai_assisted" => AiLabel::Assisted,
            _ => AiLabel::Generated,
        }
    }

    /// Nhãn gửi lên trong bản dịch; `None`: không gửi.
    pub(crate) fn check(raw: Option<&str>, problems: &mut Vec<FieldError>) -> Option<Self> {
        let raw = raw?;
        let known = [AiLabel::None, AiLabel::Assisted, AiLabel::Generated];
        let label = known.into_iter().find(|label| label.as_str() == raw);
        if label.is_none() {
            problems.push(FieldError::new(
                "translations.ai_label",
                "one_of",
                "must be `none`, `ai_assisted` or `ai_generated`",
            ));
        }
        label
    }
}

/// Bên gọi là một người (đăng nhập, API key loại người, nhân viên hỗ trợ)?
pub(crate) fn is_person(principal: &Principal) -> bool {
    matches!(principal.actor_kind(), ActorKind::Human | ActorKind::Support)
}

/// Bên gọi qua tool MCP là một AI agent dù dùng API key loại người. Mọi tool GHI gọi hàm này trước khi gọi service.
// Trả `Principal` mới: `with_actor_kind` lấy luôn `self`.
pub(crate) fn via_tool(principal: Principal) -> Principal {
    if is_person(&principal) { principal.with_actor_kind(ActorKind::Agent) } else { principal }
}

// ---- nhãn --------------------------------------------------------------------------------------------------------------

/// Nhãn sau một lần ghi chữ của bản ghi `id` ở nút `org`: `before` là nhãn đang lưu, `asked` nhãn người gọi đặt, `writes`: lệnh có ghi thứ
/// người đọc thấy. Gọi trong transaction ghi.
pub(crate) async fn settled(
    transaction: &TenantTx,
    principal: &Principal,
    (id, org): (Uuid, Uuid),
    before: AiLabel,
    asked: Option<AiLabel>,
    writes: bool,
) -> Result<AiLabel, Error> {
    let current = if writes && !is_person(principal) { AiLabel::Generated } else { before };
    let Some(asked) = asked else { return Ok(current) };
    if asked < current {
        let target = scope::target(org);
        let publisher = principal.check(transaction, &CATALOG_PUBLISH, target).await?;
        if !is_person(principal) || publisher != Decision::Allow {
            return Err(Error::forbidden(
                "catalog.ai_label_locked",
                "Only a person with `catalog.publish` can lower the AI label of `{id}`.",
            )
            .with_param("id", id));
        }
        // Bỏ thông báo cho người đọc là việc nhạy cảm: `require` để có bước xác nhận lại nếu khách đánh dấu permission này như vậy.
        principal.require_write_at(transaction, &CATALOG_PUBLISH, target).await?;
    }
    Ok(asked)
}

/// Nhãn người gọi đặt trong các bản dịch gửi lên.
pub(crate) fn asked(texts: &[CheckedText]) -> Vec<(String, AiLabel)> {
    let asked = texts.iter().filter_map(|text| Some((text.row.locale.clone(), text.asked?)));
    asked.collect()
}

/// Đặt nhãn các bản dịch của `full` sau một lệnh ghi (`before`: khối trước lệnh; sản phẩm mới thì `None`; `default`: ngôn ngữ mặc định của hàng hoá), ghi những dòng có nhãn đổi.
/// MỘT chỗ cho mọi đường ghi sản phẩm: tạo, sửa, SEO, chữ mô tả ảnh, tuỳ chọn, nhập file.
pub(crate) async fn label_texts(
    transaction: &TenantTx,
    principal: &Principal,
    before: Option<&ProductFull>,
    full: &mut ProductFull,
    asked: &[(String, AiLabel)],
    default: &str,
) -> Result<(), Error> {
    let at = (full.product.id, full.product.org_id);
    for index in 0..full.texts.len() {
        let text = &full.texts[index];
        let locale = text.locale.as_str();
        let old = before.and_then(|old| old.texts.iter().find(|one| one.locale == locale));
        let writes = old.is_none_or(|old| words(old) != words(text))
            || before.is_some_and(|old| {
                said_elsewhere(old, locale, default) != said_elsewhere(full, locale, default)
            });
        let label = match (old, before) {
            (Some(old), _) => AiLabel::stored(&old.ai_label),
            // Ngôn ngữ mới mà trang của nó hiện chữ có sẵn (tuỳ chọn, ảnh, thuộc tính): chữ đó mang nhãn cao nhất đang có.
            (None, Some(before)) if !said_elsewhere(before, locale, default).is_empty() => {
                let labels = before.texts.iter().map(|text| AiLabel::stored(&text.ai_label));
                labels.max().unwrap_or(AiLabel::None)
            }
            (None, _) => AiLabel::None,
        };
        let wanted = asked.iter().find(|(known, _)| known == locale).map(|(_, label)| *label);
        let label = settled(transaction, principal, at, label, wanted, writes).await?;
        // Đã duyệt là duyệt đúng chữ đó: bên không phải người viết tiếp thì phải duyệt lại.
        let reviewed = old.is_some_and(|old| old.ai_reviewed)
            && label != AiLabel::None
            && (is_person(principal) || !writes);
        store(transaction, &mut full.texts[index], label, reviewed).await?;
    }
    Ok(())
}

/// Một bên có `catalog.publish` mở bán `full`. Người: mọi bản dịch có nhãn thành đã duyệt. Không phải người: chỉ được khi không bản dịch nào
/// là `ai_generated`. `already`: nó đang bán sẵn.
pub(crate) async fn on_sale(
    transaction: &TenantTx,
    principal: &Principal,
    full: &mut ProductFull,
    already: bool,
) -> Result<(), Error> {
    if !is_person(principal) {
        let generated = |text: &ProductText| AiLabel::stored(&text.ai_label) == AiLabel::Generated;
        if !already && full.texts.iter().any(generated) {
            return Err(Error::conflict(
                "catalog.ai_review_required",
                "Product `{id}` has texts labelled AI-generated: a person with `catalog.publish` must put it on sale.",
            )
            .with_param("id", full.product.id));
        }
        return Ok(());
    }
    for text in &mut full.texts {
        let label = AiLabel::stored(&text.ai_label);
        store(transaction, text, label, label != AiLabel::None).await?;
    }
    Ok(())
}

async fn store(
    transaction: &TenantTx,
    text: &mut ProductText,
    label: AiLabel,
    reviewed: bool,
) -> Result<(), Error> {
    if text.ai_label == label.as_str() && text.ai_reviewed == reviewed {
        return Ok(());
    }
    text.ai_label = label.as_str().to_owned();
    text.ai_reviewed = reviewed;
    transaction
        .update::<ProductText>()
        .set(ProductText::AI_LABEL, text.ai_label.clone())
        .set(ProductText::AI_REVIEWED, reviewed)
        .filter(ProductText::ID.eq(text.id))
        .exec()
        .await?;
    Ok(())
}

/// Chữ người đọc thấy của một bản dịch.
fn words(text: &ProductText) -> ([&str; 8], bool) {
    let words = [
        &text.name,
        &text.slug,
        &text.summary,
        &text.description,
        &text.unit,
        &text.meta_title,
        &text.meta_description,
        &text.canonical_url,
    ];
    (words.map(String::as_str), text.noindex)
}

/// Chữ người đọc ngôn ngữ `locale` thấy mà nằm ngoài bản dịch, mỗi chữ kèm CHỖ của nó: mô tả ảnh (đúng ngôn ngữ, không mượn), tên tuỳ chọn
/// và giá trị, thuộc tính kiểu chữ, bảo hành (thiếu thì mượn ngôn ngữ `default`, rồi ngôn ngữ đầu, đúng như trang công khai). Có chỗ thì đảo
/// hai chữ có sẵn cũng là viết; sắp theo chỗ thì đổi thứ tự hiện không phải là viết.
///
/// Dòng nhãn hàng mượn tiếng Việt chứ không mượn `default` (`rules/public.rs`), nên chữ tiếng Việt của thứ mà ngôn ngữ này thiếu cũng tính.
/// Tính cả thuộc tính không nằm trên nhãn: gắn nhãn thừa thì một người hạ được, sót thì trang thiếu thông báo.
fn said_elsewhere(full: &ProductFull, locale: &str, default: &str) -> Vec<(String, String)> {
    let mut said: Vec<(String, String)> = Vec::new();
    let mut say = |place: String, text: &str| {
        if !text.is_empty() {
            said.push((place, text.to_owned()));
        }
    };
    for (file, alts) in &full.image_alts {
        say(format!("alt/{file}"), alts.get(locale).map_or("", String::as_str));
    }
    for option in &full.options {
        let code = &option.code;
        say(format!("option/{code}"), name_in(&option.names, locale, default));
        for value in &option.values {
            say(format!("option/{code}/{}", value.code), name_in(&value.names, locale, default));
        }
    }
    for value in full.attributes.iter().filter(|value| value.kind == Kind::Text) {
        // `{"vi": "…"}`.
        let Some(by_locale) = value.value.as_object() else { continue };
        let in_locale = |locale: &str| by_locale.get(locale).and_then(|text| text.as_str());
        let first = || by_locale.values().next().and_then(|text| text.as_str());
        let shown = in_locale(locale).or_else(|| in_locale(default)).or_else(first);
        let place = format!("attribute/{}/{}", value.row.attribute_id, value.row.owner_id);
        if in_locale(locale).is_none() {
            say(format!("{place}/label"), in_locale(LABEL_LOCALE).unwrap_or_default());
        }
        say(place, shown.unwrap_or_default());
    }
    if let Some(warranty) = &full.warranty {
        if let Some(text) = warranty.text_in(locale, default) {
            say("warranty/place".to_owned(), &text.place);
            say("warranty/conditions".to_owned(), &text.conditions);
            say("warranty/exclusions".to_owned(), &text.exclusions);
        }
        if let Some(text) = warranty.texts.get(LABEL_LOCALE)
            && warranty.texts.get(locale).is_none_or(|own| own.place.is_empty())
        {
            say("warranty/place/label".to_owned(), &text.place);
        }
    }
    said.sort_unstable();
    said
}

// ---- quyền `_own` --------------------------------------------------------------------------------------------------------

/// Sản phẩm do chính bên gọi tạo: cùng tài khoản, cùng khoá API (hay cùng không có), cùng loại bên gọi.
pub(crate) fn owns(principal: &Principal, product: &Product) -> bool {
    product.created_by == Some(principal.user_id())
        && product.creator_key_id == principal.api_key_id()
        && product.creator_kind == principal.actor_kind().as_str()
}

/// Chốt sớm của handler: có một trong hai permission ở đâu đó; service kiểm nút và người tạo.
pub(crate) fn may_attempt(
    principal: &Principal,
    full: &ScopedPermission,
    own: &ScopedPermission,
) -> Result<(), Error> {
    principal.may_attempt(full).or_else(|error| principal.may_attempt(own).map_err(|_| error))
}

/// Permission để chọn nút mặc định cho sản phẩm mới.
pub(crate) fn create_permission(principal: &Principal) -> &'static ScopedPermission {
    if principal.may_attempt(&CATALOG_WRITE).is_ok() { &CATALOG_WRITE } else { &CATALOG_WRITE_OWN }
}

/// Được tạo sản phẩm ở nút `org`: `catalog.write`, hay `catalog.write_own` (sản phẩm mới luôn là của mình).
pub(crate) async fn require_create(
    transaction: &TenantTx,
    principal: &Principal,
    org: Uuid,
) -> Result<(), Error> {
    let permission = create_permission(principal);
    let first = principal.require_write_at(transaction, permission, scope::target(org)).await;
    let Err(error) = first else { return Ok(()) };
    let own = principal.check(transaction, &CATALOG_WRITE_OWN, scope::target(org)).await?;
    if !scope::is_scope_error(&error) || own != Decision::Allow {
        return Err(error);
    }
    principal.require_write_at(transaction, &CATALOG_WRITE_OWN, scope::target(org)).await
}

/// Được sửa `product`: `catalog.write` ở nút của nó, hay `catalog.write_own` khi nó là của mình và chưa từng mở bán. Không đọc được nó
/// thì `hidden` (404). Lệnh ghi gọi TRONG transaction.
pub(crate) async fn require_write<D: Executor>(
    db: &D,
    principal: &Principal,
    product: &Product,
    hidden: impl FnOnce() -> Error,
) -> Result<(), Error> {
    either(db, principal, product, (&CATALOG_WRITE, &CATALOG_WRITE_OWN), true, hidden).await
}

/// Như [`require_write`] nhưng kiểm sớm, ngoài transaction ghi (trước khi gọi module khác): không khoá nút. Lệnh ghi kiểm lại.
pub(crate) async fn early_write<D: Executor>(
    db: &D,
    principal: &Principal,
    product: &Product,
    hidden: impl FnOnce() -> Error,
) -> Result<(), Error> {
    either(db, principal, product, (&CATALOG_WRITE, &CATALOG_WRITE_OWN), false, hidden).await
}

/// Được đưa `product` vào thùng rác: `catalog.delete`, hay `catalog.delete_own` với cùng điều kiện.
pub(crate) async fn require_delete<D: Executor>(
    db: &D,
    principal: &Principal,
    product: &Product,
    hidden: impl FnOnce() -> Error,
) -> Result<(), Error> {
    either(db, principal, product, (&CATALOG_DELETE, &CATALOG_DELETE_OWN), true, hidden).await
}

async fn either<D: Executor>(
    db: &D,
    principal: &Principal,
    product: &Product,
    (full, own): (&ScopedPermission, &ScopedPermission),
    writing: bool,
    hidden: impl FnOnce() -> Error,
) -> Result<(), Error> {
    let target = || scope::target(product.org_id);
    let require = async |permission: &ScopedPermission| {
        if writing {
            principal.require_write_at(db, permission, target()).await
        } else {
            principal.require_at(db, permission, target()).await
        }
    };
    let Err(error) = require(full).await else { return Ok(()) };
    // Nút đang khoá: lỗi đó phải tới người gọi, không đi vòng bằng quyền hẹp hơn. Lỗi đòi xác nhận lại (`catalog.delete`) thì được đi
    // vòng: bỏ bản nháp của chính mình không cần xác nhận.
    if error.code() != "org_frozen"
        && owns(principal, product)
        && principal.check(db, own, target()).await? == Decision::Allow
    {
        // Của mình thì biết nó tồn tại: 403 chứ không 404.
        if product.first_active_at.is_some() {
            return Err(error);
        }
        return require(own).await;
    }
    Err(scope::conceal(principal, db, product.org_id, error, hidden).await?)
}
