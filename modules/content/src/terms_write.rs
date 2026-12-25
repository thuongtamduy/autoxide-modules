//! Ghi chuyên mục / thẻ TRONG transaction của bên gọi: một lệnh REST ghi một term (`terms.rs`), file CSV ghi cả file trong một
//! transaction (`sheets/`). Mọi luật ghi ở đây nên hai đường cho cùng kết quả.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Change;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use uuid::Uuid;

use crate::ai_label::{self, AiLabel, LiveEdit};
use crate::canonical::Addresses;
use crate::config::Locales;
use crate::permissions::CONTENT_MANAGE;
use crate::redirects_auto::Writer;
use crate::scope;
use crate::terms::{TermService, lock_tree, term_not_found, term_subject};
use crate::terms_check::{CheckedText, check_count, check_partial};
use crate::terms_model::*;
use crate::terms_moved;
use crate::terms_seo;

/// Term sắp tạo: chữ của nó đã kiểm riêng.
#[derive(Debug, Clone, Copy)]
pub(crate) struct NewRow {
    pub kind: TermKind,
    pub parent: Option<Uuid>,
    /// Nút tổ chức (website).
    pub org: Uuid,
}

impl TermService {
    /// Tạo term với chữ `texts` đã kiểm (`check_texts`, `ensure_enabled`).
    pub(crate) async fn create_in(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        row: NewRow,
        texts: Vec<CheckedText>,
    ) -> Result<TermWithTexts, Error> {
        let now = Timestamp::now();
        let term = Term {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: row.org,
            kind: row.kind.as_str().to_owned(),
            parent_id: row.parent,
            created_at: now,
            updated_at: now,
        };
        principal.require_write_at(transaction, &CONTENT_MANAGE, scope::target(row.org)).await?;
        if let Some(parent) = row.parent {
            lock_tree(transaction, tenant).await?;
            let chain = ancestors(transaction, parent).await?;
            if chain.is_empty() {
                return Err(parent_missing());
            }
            ensure_parent_visible(transaction, tenant, parent, row.org).await?;
            if chain.len() + 1 > MAX_DEPTH {
                return Err(too_deep());
            }
        }
        transaction.insert(term.clone()).exec().await?;
        let texts = label_texts(transaction, principal, &term, texts).await?;
        let rows = insert_texts(transaction, tenant, &term, texts, &[]).await?;
        let created = TermWithTexts { term, texts: rows };
        let event = TermCreated(Change::created(snapshot(&created)));
        self.outbox()
            .record(
                transaction,
                tenant,
                modules_common::caller::actor(principal),
                term_subject(created.term.id),
                &event,
            )
            .await?;
        Ok(created)
    }

    /// Như [`TermService::update`], trong `transaction`.
    #[expect(
        clippy::too_many_arguments,
        reason = "mọi thứ một lệnh sửa cần, đọc trước transaction"
    )]
    pub(crate) async fn update_in(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: TermChanges,
        expected: Option<Timestamp>,
        (locales, addresses): (&Locales, &Addresses),
    ) -> Result<TermWithTexts, Error> {
        // Khoá dòng term trước khi đọc bản dịch: danh sách mới (và nhãn AI) ghép từ bản đang lưu, nên hai lần sửa đồng
        // thời phải đi lần lượt.
        transaction.find::<Term>().filter(Term::ID.eq(id)).for_update().one().await?;
        let before = load_in(transaction, id).await?;
        scope::write(principal, transaction, &CONTENT_MANAGE, before.term.org_id, || {
            term_not_found(id)
        })
        .await?;
        let mut problems = Vec::new();
        for removed in &changes.remove_locales {
            if !before.texts.iter().any(|text| &text.locale == removed) {
                problems.push(FieldError::new(
                    "remove_locales",
                    "not_found",
                    "the term has no text in this language",
                ));
            }
        }
        check_count(changes.upsert.len(), "translations", &mut problems);
        check_count(changes.remove_locales.len(), "remove_locales", &mut problems);
        // Phần gửi lên được kiểm riêng (trường vắng của ngôn ngữ đã có thì giữ nguyên), rồi gộp vào bản hiện có.
        let checked = check_partial(&changes.upsert, &before.texts, &mut problems);
        let kept: Vec<LabelledText> = before
            .texts
            .iter()
            .filter(|text| !changes.remove_locales.contains(&text.locale))
            .filter(|text| !checked.iter().any(|new| new.locale == text.locale))
            .map(|text| LabelledText {
                locale: text.locale.clone(),
                name: text.name.clone(),
                slug: text.slug.clone(),
                description: text.description.clone(),
                label: AiLabel::stored(&text.ai_label),
            })
            .collect();
        if kept.is_empty() && checked.is_empty() {
            problems.push(FieldError::new(
                "translations",
                "required",
                "needs at least one language",
            ));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        ensure_enabled(locales, &checked, &before.texts)?;
        // Bump phiên bản, kiểm `If-Match` ngay trong câu UPDATE.
        let mut update = transaction
            .update::<Term>()
            .set(Term::UPDATED_AT, Timestamp::now())
            .filter(Term::ID.eq(id));
        if let Some(expected) = expected {
            update = update.filter(Term::UPDATED_AT.eq(expected));
        }
        let Some(term) = update.returning().await?.into_iter().next() else {
            return Err(version::changed());
        };
        // Sau khi kiểm phiên bản: người cầm bản cũ nhận 412, không phải lỗi nhãn tính từ bản mới. Chỉ ngôn ngữ gửi lên
        // đổi nhãn; ngôn ngữ khác giữ nguyên.
        let mut finals = kept;
        finals.extend(label_texts(transaction, principal, &term, checked).await?);
        transaction.delete::<TermText>().filter(TermText::TERM_ID.eq(id)).exec().await?;
        let texts = insert_texts(transaction, tenant, &term, finals, &before.texts).await?;
        terms_seo::drop_in(transaction, id, Some(&changes.remove_locales)).await?;
        let after = TermWithTexts { term, texts };
        // Địa chỉ cũ của ngôn ngữ đổi slug hay bị bỏ: chuyển hướng, cùng transaction.
        let writer =
            Writer { outbox: self.outbox(), tenant, principal, mounts: addresses.mounts() };
        terms_moved::texts_changed(
            transaction,
            &writer,
            addresses,
            &after.term,
            &before.texts,
            &after.texts,
        )
        .await?;
        let event = TermUpdated(Change::updated(snapshot(&before), snapshot(&after)));
        self.outbox()
            .record(
                transaction,
                tenant,
                modules_common::caller::actor(principal),
                term_subject(id),
                &event,
            )
            .await?;
        Ok(after)
    }

    /// Như [`TermService::move_term`], trong `transaction`.
    pub(crate) async fn move_in(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        parent: Option<Uuid>,
        expected: Option<Timestamp>,
    ) -> Result<TermWithTexts, Error> {
        // Khoá trước khi đọc cây: hai lần chuyển cùng lúc không thể cùng qua khâu chặn vòng.
        lock_tree(transaction, tenant).await?;
        let before = load_in(transaction, id).await?;
        scope::write(principal, transaction, &CONTENT_MANAGE, before.term.org_id, || {
            term_not_found(id)
        })
        .await?;
        if before.term.kind != TermKind::Category.as_str() {
            return Err(Error::validation(vec![FieldError::new(
                "parent_id",
                "not_allowed",
                "tags are flat; only categories have a parent",
            )]));
        }
        if let Some(parent) = parent {
            let chain = ancestors(transaction, parent).await?;
            if chain.is_empty() {
                return Err(parent_missing());
            }
            ensure_parent_visible(transaction, tenant, parent, before.term.org_id).await?;
            if chain.contains(&id) {
                return Err(Error::conflict(
                    "content.term_cycle",
                    "A category cannot go under itself or one of its subcategories.",
                ));
            }
            let height = subtree_height(transaction, id).await?;
            if chain.len() + height > MAX_DEPTH {
                return Err(too_deep());
            }
        }
        let mut update = transaction
            .update::<Term>()
            .set(Term::UPDATED_AT, Timestamp::now())
            .set(Term::PARENT_ID, parent)
            .filter(Term::ID.eq(id));
        if let Some(expected) = expected {
            update = update.filter(Term::UPDATED_AT.eq(expected));
        }
        let Some(term) = update.returning().await?.into_iter().next() else {
            return Err(version::changed());
        };
        // Đọc lại bản dịch: một PATCH khác có thể vừa commit sau lần đọc `before`.
        let texts = load_in(transaction, id).await?.texts;
        let after = TermWithTexts { term, texts };
        let event = TermUpdated(Change::updated(snapshot(&before), snapshot(&after)));
        self.outbox()
            .record(
                transaction,
                tenant,
                modules_common::caller::actor(principal),
                term_subject(id),
                &event,
            )
            .await?;
        Ok(after)
    }

    /// Như [`TermService::set_entry_terms`], trong `transaction`; `term_ids` không trùng nhau. Trả các term và phiên bản mới của mục.
    pub(crate) async fn set_entry_terms_in(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        term_ids: &[Uuid],
        expected: Option<Timestamp>,
    ) -> Result<(HashMap<Uuid, Term>, Timestamp), Error> {
        // Khoá mục (kiểm quyền đăng, phiên bản): hai lần đặt term cùng lúc cho một mục chạy lần lượt (không đọc dở
        // dữ liệu của nhau), lệnh đăng / gỡ đồng thời cũng chờ.
        let (mut version, entry_org) =
            crate::publish::lock_for_live_change(transaction, principal, entry_id, expected)
                .await?;
        // Khoá chia sẻ trên các term: xoá term đang chạy thì chờ, hoặc đã xoá xong thì ở đây thấy thiếu.
        let found: HashMap<Uuid, Term> = if term_ids.is_empty() {
            HashMap::new()
        } else {
            transaction
                .find::<Term>()
                .filter(Term::ID.is_in(term_ids.to_vec()))
                .for_share()
                .all()
                .await?
                .into_iter()
                .map(|term| (term.id, term))
                .collect()
        };
        // Chỉ term của nút mục hay nút trên nó (website của mục thấy được); term của nhánh khác báo như không có.
        let chain = if found.values().all(|term| term.org_id == entry_org) {
            vec![entry_org]
        } else {
            crate::scope::chain(transaction, tenant, entry_org).await?
        };
        if term_ids.iter().any(|id| found.get(id).is_none_or(|term| !chain.contains(&term.org_id)))
        {
            return Err(Error::validation(vec![FieldError::new(
                "term_ids",
                "not_found",
                "lists a category or tag that does not exist",
            )]));
        }
        let old: Vec<Uuid> = transaction
            .find::<EntryTerm>()
            .filter(EntryTerm::ENTRY_ID.eq(entry_id))
            .order_asc(EntryTerm::SORT_ORDER)
            .all()
            .await?
            .into_iter()
            .map(|link| link.term_id)
            .collect();
        transaction.delete::<EntryTerm>().filter(EntryTerm::ENTRY_ID.eq(entry_id)).exec().await?;
        let tenant_key = TenantKey::new(tenant.id());
        let rows: Vec<EntryTerm> = term_ids
            .iter()
            .zip(0i32..)
            .map(|(term_id, sort_order)| EntryTerm {
                id: Uuid::now_v7(),
                tenant_id: tenant_key,
                entry_id,
                term_id: *term_id,
                sort_order,
            })
            .collect();
        if !rows.is_empty() {
            transaction.insert_many(rows).exec().await?;
        }
        if old != *term_ids {
            version = crate::publish::touch(transaction, entry_id).await?;
            let event = EntryTermsChanged(Change::updated(
                EntryTermsSnapshot { org_id: entry_org, entry_id, term_ids: old },
                EntryTermsSnapshot { org_id: entry_org, entry_id, term_ids: term_ids.to_vec() },
            ));
            self.outbox()
                .record(
                    transaction,
                    tenant,
                    modules_common::caller::actor(principal),
                    Some(format!("content.entry:{entry_id}")),
                    &event,
                )
                .await?;
        }
        Ok((found, version))
    }
}

/// Mọi ngôn ngữ trong `texts` phải đang bật, trừ ngôn ngữ term đã có chữ (`existing`).
pub(crate) fn ensure_enabled(
    locales: &Locales,
    texts: &[CheckedText],
    existing: &[TermText],
) -> Result<(), Error> {
    let refused = texts.iter().find(|text| {
        !locales.allows(&text.locale) && !existing.iter().any(|old| old.locale == text.locale)
    });
    refused.map_or(Ok(()), |text| Err(locales.not_allowed(&text.locale)))
}

/// Chuỗi từ `start` lên gốc (gồm `start`); rỗng khi `start` không phải chuyên mục. Dừng sau [`MAX_DEPTH`] + 1 bước:
/// cây hợp lệ không sâu hơn, và chặn vòng lặp nếu dữ liệu hỏng.
async fn ancestors(transaction: &TenantTx, start: Uuid) -> Result<Vec<Uuid>, Error> {
    let mut chain = Vec::new();
    let mut current = Some(start);
    while let Some(id) = current {
        if chain.len() > MAX_DEPTH {
            break;
        }
        let row = transaction.find::<Term>().filter(Term::ID.eq(id)).one().await?;
        match row {
            Some(row) if row.kind == TermKind::Category.as_str() => {
                chain.push(id);
                current = row.parent_id;
            }
            _ => return Ok(chain),
        }
    }
    Ok(chain)
}

/// Số cấp của nhánh gốc ở `id` (chỉ `id` là 1).
async fn subtree_height(transaction: &TenantTx, id: Uuid) -> Result<usize, Error> {
    let mut height = 1;
    let mut level = vec![id];
    while height <= MAX_DEPTH {
        let children = transaction
            .find::<Term>()
            .filter(Term::PARENT_ID.is_in(level.iter().map(|id| Some(*id)).collect::<Vec<_>>()))
            .all()
            .await?;
        if children.is_empty() {
            break;
        }
        height += 1;
        level = children.into_iter().map(|term| term.id).collect();
    }
    Ok(height)
}

pub(crate) async fn load_in(transaction: &TenantTx, id: Uuid) -> Result<TermWithTexts, Error> {
    let term = transaction
        .find::<Term>()
        .filter(Term::ID.eq(id))
        .one()
        .await?
        .ok_or_else(|| term_not_found(id))?;
    let mut texts = transaction.find::<TermText>().filter(TermText::TERM_ID.eq(id)).all().await?;
    texts.sort_by(|a, b| a.locale.cmp(&b.locale));
    Ok(TermWithTexts { term, texts })
}

/// Bản dịch sắp ghi, đã có nhãn AI.
struct LabelledText {
    locale: String,
    name: String,
    slug: String,
    description: String,
    label: AiLabel,
}

/// Tính nhãn AI của các bản dịch `texts` mà người gọi vừa gửi cho `term` (`ai_label::live_label`).
async fn label_texts(
    transaction: &TenantTx,
    principal: &Principal,
    term: &Term,
    texts: Vec<CheckedText>,
) -> Result<Vec<LabelledText>, Error> {
    let mut labelled = Vec::with_capacity(texts.len());
    for text in texts {
        let edit = LiveEdit {
            id: term.id,
            org: term.org_id,
            before: text.label_before,
            asked: text.label_asked,
            writes_content: true,
        };
        labelled.push(LabelledText {
            label: ai_label::live_label(transaction, principal, edit).await?,
            locale: text.locale,
            name: text.name,
            slug: text.slug,
            description: text.description,
        });
    }
    Ok(labelled)
}

/// Ghi chữ của `term`. Ngôn ngữ đã có trong `before` giữ ID của dòng cũ, ngôn ngữ mới thì ID suy ra (`twin_id.rs`): khách tách ra rồi gộp
/// lại phải thấy đó là cùng một dòng.
async fn insert_texts(
    transaction: &TenantTx,
    tenant: &TenantContext,
    term: &Term,
    texts: Vec<LabelledText>,
    before: &[TermText],
) -> Result<Vec<TermText>, Error> {
    let mut rows: Vec<TermText> = texts
        .into_iter()
        .map(|text| TermText {
            id: before.iter().find(|old| old.locale == text.locale).map_or_else(
                || crate::twin_id::of("content_term_text", term.id, &text.locale),
                |old| old.id,
            ),
            tenant_id: TenantKey::new(tenant.id()),
            term_id: term.id,
            kind: term.kind.clone(),
            locale: text.locale,
            search_folded: autoxide_kernel::search::word_key(&text.name),
            name: text.name,
            slug: text.slug,
            description: text.description,
            ai_label: text.label.as_str().to_owned(),
        })
        .collect();
    for row in &rows {
        // Unique index quyết slug trùng, không phải câu đọc trước.
        transaction.insert(row.clone()).exec().await.map_err(|error| {
            if is_unique_violation(&error) {
                Error::conflict(
                    "content.term_slug_taken",
                    "Another category or tag of the same kind already uses the slug `{slug}` in language `{locale}`.",
                )
                .with_param("slug", &row.slug)
                .with_param("locale", &row.locale)
            } else {
                error
            }
        })?;
    }
    rows.sort_by(|a, b| a.locale.cmp(&b.locale));
    Ok(rows)
}

pub(crate) fn snapshot(term: &TermWithTexts) -> TermSnapshot {
    TermSnapshot {
        org_id: term.term.org_id,
        kind: term.term.kind.clone(),
        parent_id: term.term.parent_id,
        names: term
            .texts
            .iter()
            .map(|text| TermNameSnapshot {
                locale: text.locale.clone(),
                name: text.name.clone(),
                slug: text.slug.clone(),
                ai_label: text.ai_label.clone(),
            })
            .collect(),
    }
}

/// Chuyên mục cha `parent` phải ở nút của chuyên mục con (`org`) hay nút trên nó; của nhánh khác báo như không có.
async fn ensure_parent_visible(
    transaction: &TenantTx,
    tenant: &TenantContext,
    parent: Uuid,
    org: Uuid,
) -> Result<(), Error> {
    let row = transaction.find::<Term>().filter(Term::ID.eq(parent)).one().await?;
    let Some(row) = row else { return Err(parent_missing()) };
    if row.org_id == org || scope::chain(transaction, tenant, org).await?.contains(&row.org_id) {
        Ok(())
    } else {
        Err(parent_missing())
    }
}

fn parent_missing() -> Error {
    Error::validation(vec![FieldError::new("parent_id", "not_found", "no category has this id")])
}

fn too_deep() -> Error {
    Error::conflict("content.term_too_deep", "Categories can be at most {max_depth} levels deep.")
        .with_param("max_depth", MAX_DEPTH)
}
