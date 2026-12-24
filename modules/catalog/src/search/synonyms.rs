//! Từ đồng nghĩa người bán khai: `nồi cơm điện` = `rice cooker`. Tìm từ nào cũng ra hàng mang từ kia.
//!
//! Ghép vào khoá tìm của sản phẩm lúc GHI chứ không mở rộng chữ tìm lúc hỏi: câu tìm vẫn là câu của core, nhanh như không có từ đồng nghĩa, và
//! ô tìm, gợi ý, bộ đếm không thể hiểu khác nhau. Đổi lại, sửa từ đồng nghĩa thì job (`refresh.rs`) tính lại các sản phẩm liên quan.
//!
//! Chung cả khách, không theo nút: đó là vốn từ, không phải dữ liệu của một cửa hàng; hàng chung ở nút trên cũng dùng nó.

use std::collections::BTreeSet;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Change, Event, EventInfo, Outbox};
use autoxide_kernel::http::Schema;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::search::word_key;
use autoxide_kernel::tenancy::{TenantContext, root_of};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use serde::Serialize;
use uuid::Uuid;

use super::refresh::{Refresher, Which};
use crate::categories::fail_if;
use crate::permissions::{CATALOG_MANAGE, CATALOG_READ};
use crate::{options, scope, text};

const TERMS_MIN: usize = 2;
const TERMS_MAX: usize = 20;
const TERM_MAX_LENGTH: usize = 60;
/// Mỗi lần ghi sản phẩm đọc hết chúng.
const SETS_MAX: i64 = 500;
/// Trần chữ thêm vào khoá tìm của một dòng, khi tên hàng dính rất nhiều nhóm.
const ADDED_MAX: usize = 4_000;

/// Một nhóm từ đồng nghĩa.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_synonym", scope = tenant)]
pub(crate) struct Synonym {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Danh sách từ như người bán gõ, dạng JSON.
    pub terms: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Synonym {
    pub(crate) fn list(&self) -> Result<Vec<String>, Error> {
        options::from_json(&self.terms)
    }
}

/// Mọi nhóm của khách, ở dạng khoá từ.
#[derive(Debug, Default)]
pub(crate) struct Synonyms(Vec<Vec<String>>);

impl Synonyms {
    /// `key` thêm các từ đồng nghĩa của những từ nó có. Một lượt: từ vừa thêm không kéo theo nhóm khác.
    pub(super) fn added_to(&self, key: String) -> String {
        let mut whole = key.clone();
        for set in self.0.iter().filter(|set| set.iter().any(|term| key.contains(term.as_str()))) {
            for term in set.iter().filter(|term| !key.contains(term.as_str())) {
                if whole.len() + term.len() > key.len() + ADDED_MAX {
                    return whole;
                }
                // Cả hai đều có khoảng trắng hai đầu.
                whole.push_str(term.trim_start());
            }
        }
        whole
    }
}

pub(super) async fn load(transaction: &TenantTx) -> Result<Synonyms, Error> {
    let rows = transaction.find::<Synonym>().order_asc(Synonym::ID).all().await?;
    let sets = rows.iter().map(|row| Ok(keys(&row.list()?)));
    Ok(Synonyms(sets.collect::<Result<_, Error>>()?))
}

fn keys(terms: &[String]) -> Vec<String> {
    terms.iter().map(|term| word_key(term)).collect()
}

/// Synonyms, as events tell them.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct SynonymSnapshot {
    /// Words and phrases that mean the same.
    pub terms: Vec<String>,
}

/// Payload of `catalog.synonyms_changed`: a set of synonyms `before` and `after`; one side is missing when it was created or
/// deleted.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SynonymsChanged(pub Change<SynonymSnapshot>);

impl Event for SynonymsChanged {
    const NAME: &'static str = "catalog.synonyms_changed";
}

pub(super) fn events() -> Vec<EventInfo> {
    vec![EventInfo::of::<SynonymsChanged>(
        "A set of search synonyms was created, changed or deleted.",
    )]
}

pub(crate) struct SynonymService {
    outbox: Outbox,
    refresher: Refresher,
}

impl SynonymService {
    pub(super) fn new(outbox: Outbox, refresher: Refresher) -> Self {
        SynonymService { outbox, refresher }
    }

    /// Một trang nhóm, mới tạo trước. Ai đọc được danh mục hàng ở một nút bất kỳ thì đọc được.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<Synonym>, Error> {
        principal.may_attempt(&CATALOG_READ)?;
        tenant.db().read().find::<Synonym>().page(Synonym::ID, page).await
    }

    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        terms: &[String],
    ) -> Result<Synonym, Error> {
        let terms = check(terms)?;
        let transaction = tenant.db().begin_write().await?;
        manage(&transaction, tenant, principal).await?;
        // Hai lệnh tạo cùng lúc không cùng lọt qua trần.
        transaction.lock_key("catalog.synonyms").await?;
        if transaction.find::<Synonym>().count().await? >= SETS_MAX {
            return Err(Error::conflict(
                "catalog.synonyms_full",
                "There are {sets_max} sets of synonyms already; delete or merge some first.",
            )
            .with_param("sets_max", SETS_MAX));
        }
        let now = Timestamp::now();
        let row = Synonym {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            terms: options::to_json(&terms)?,
            created_at: now,
            updated_at: now,
        };
        transaction.insert(row.clone()).exec().await?;
        let change = Change::created(SynonymSnapshot { terms });
        self.changed(&transaction, tenant, principal, row.id, change).await?;
        transaction.commit().await?;
        Ok(row)
    }

    /// Thay cả danh sách từ của nhóm.
    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        terms: &[String],
        expected: Option<Timestamp>,
    ) -> Result<Synonym, Error> {
        let terms = check(terms)?;
        let transaction = tenant.db().begin_write().await?;
        let before = lock(&transaction, tenant, principal, id, expected).await?;
        let old = before.list()?;
        if old == terms {
            transaction.rollback().await?;
            return Ok(before);
        }
        let update = transaction
            .update::<Synonym>()
            .set(Synonym::TERMS, options::to_json(&terms)?)
            .set(Synonym::UPDATED_AT, Timestamp::now())
            .filter(Synonym::ID.eq(id));
        let row = update.returning().await?.into_iter().next().ok_or_else(version::changed)?;
        let change = Change::updated(SynonymSnapshot { terms: old }, SynonymSnapshot { terms });
        self.changed(&transaction, tenant, principal, id, change).await?;
        transaction.commit().await?;
        Ok(row)
    }

    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let before = lock(&transaction, tenant, principal, id, expected).await?;
        transaction.delete::<Synonym>().filter(Synonym::ID.eq(id)).exec().await?;
        let change = Change::deleted(SynonymSnapshot { terms: before.list()? });
        self.changed(&transaction, tenant, principal, id, change).await?;
        transaction.commit().await
    }

    /// Ghi event, và xếp việc tính lại các sản phẩm có một từ của nhóm, trước hay sau thay đổi.
    async fn changed(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        change: Change<SynonymSnapshot>,
    ) -> Result<(), Error> {
        let sides = [&change.before, &change.after];
        let terms = sides.into_iter().flatten().flat_map(|side| keys(&side.terms));
        let terms: BTreeSet<String> = terms.collect();
        let which = Which::Terms(terms.into_iter().collect());
        self.refresher.enqueue(transaction, tenant, which).await?;
        let (actor, subject) =
            (modules_common::caller::actor(principal), Some(format!("catalog.synonym:{id}")));
        self.outbox.record(transaction, tenant, actor, subject, &SynonymsChanged(change)).await
    }
}

async fn manage(
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
) -> Result<(), Error> {
    let root = scope::target(root_of(tenant.id()).as_uuid());
    principal.require_write_at(transaction, &CATALOG_MANAGE, root).await?;
    Ok(())
}

async fn lock(
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
    expected: Option<Timestamp>,
) -> Result<Synonym, Error> {
    manage(transaction, tenant, principal).await?;
    let find = transaction.find::<Synonym>().filter(Synonym::ID.eq(id)).for_update();
    let row = find.one().await?.ok_or_else(|| {
        Error::not_found("catalog.synonym_not_found", "There is no set of synonyms `{id}`.")
            .with_param("id", id)
    })?;
    if expected.is_some_and(|expected| expected != row.updated_at) {
        return Err(version::changed());
    }
    Ok(row)
}

fn check(given: &[String]) -> Result<Vec<String>, Error> {
    let mut problems = Vec::new();
    if !(TERMS_MIN..=TERMS_MAX).contains(&given.len()) {
        problems.push(
            FieldError::new("terms", "length", "must have {terms_min} to {terms_max} entries")
                .with_param("terms_min", TERMS_MIN)
                .with_param("terms_max", TERMS_MAX),
        );
        fail_if(std::mem::take(&mut problems))?;
    }
    let terms: Vec<String> = given
        .iter()
        .map(|term| text::line("terms", term, 1, TERM_MAX_LENGTH, &mut problems))
        .collect();
    let keys = keys(&terms);
    if problems.is_empty() && keys.iter().any(String::is_empty) {
        problems.push(FieldError::new(
            "terms",
            "required",
            "must have a letter or digit in every entry",
        ));
    }
    if problems.is_empty() && keys.iter().collect::<BTreeSet<_>>().len() != keys.len() {
        problems.push(FieldError::new(
            "terms",
            "duplicate",
            "lists the same words twice (case and accents do not count)",
        ));
    }
    fail_if(problems)?;
    Ok(terms)
}
