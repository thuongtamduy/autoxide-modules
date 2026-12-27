//! Điều kiện bán trên trang sản phẩm công khai. Chỉ những gì luật buộc người mua phải biết: không ghi chú, không file, không ID giấy tờ.

use autoxide_kernel::error::Error;
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Date;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::pack::{self, Names};
use super::shown::Shown;

/// One mandatory piece of information about the goods.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicLabelLineResponse {
    /// For this variant only; `null`: for the whole product.
    variant_id: Option<Uuid>,
    /// Such as `xuat-xu` (origin) or `don-vi-chiu-trach-nhiem` (who is responsible for the goods).
    #[schema(example = "xuat-xu")]
    code: String,
    #[schema(example = "Xuất xứ hàng hoá")]
    name: String,
    /// Plain text.
    #[schema(example = "Sản xuất tại Việt Nam")]
    value: String,
}

/// A document the law has shops publish.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicDocumentResponse {
    kind: String,
    name: String,
    number: String,
    issuer: String,
    /// Whom it was issued to; empty: not stated.
    holder: String,
    issued_on: Option<Date>,
    /// Last day it is valid.
    expires_on: Option<Date>,
}

/// What buyers must be told or asked before they buy. Show all of it on the product page.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicSaleConditionsResponse {
    /// `false`: it may not be sold today, whatever `sale_status` says; offer no way to buy it.
    allowed: bool,
    /// Buyers must be at least this old: ask before you show the product, and again when they pay.
    min_age: Option<i32>,
    /// `true`: visitors state their name and age before they see or find the product; keep it out of what people under `min_age` see.
    age_declaration: bool,
    /// `true`: an order placed online may not be paid in cash, on delivery included.
    no_cash: bool,
    /// Most of this product, all variants together, in one order.
    max_per_order: Option<i64>,
    /// Sentences to show word for word, such as warnings.
    statements: Vec<String>,
    /// The mandatory content of the label, such as origin and who is responsible for the goods.
    label: Vec<PublicLabelLineResponse>,
    documents: Vec<PublicDocumentResponse>,
    /// Why the goods have no label, such as used goods; `null`: they have one.
    label_exemption: Option<String>,
}

fn name(names: &Names, locale: &str) -> String {
    let found = names.get(locale).or_else(|| names.get("vi"));
    found.cloned().unwrap_or_default()
}

impl PublicSaleConditionsResponse {
    pub(crate) fn of(shown: &Shown, locale: &str, fallback: &str) -> Result<Self, Error> {
        let law = pack::law()?;
        let label = shown.label.iter().filter_map(|line| {
            let names = line.names();
            Some(PublicLabelLineResponse {
                variant_id: line.variant_id,
                code: line.code.clone(),
                name: crate::options::name_in(names, locale, fallback).to_owned(),
                // Luật đòi tiếng Việt: thiếu chữ ở ngôn ngữ đang xem thì hiện chữ tiếng Việt.
                value: line.text(locale, "vi")?,
            })
        });
        let documents = shown.documents.iter().map(|one| PublicDocumentResponse {
            name: law
                .document_kind(&one.kind)
                .map_or_else(|| one.kind.clone(), |kind| name(&kind.names, locale)),
            kind: one.kind.clone(),
            number: one.number.clone(),
            issuer: one.issuer.clone(),
            holder: one.holder.clone(),
            issued_on: one.issued_on,
            expires_on: one.expires_on,
        });
        let exemption = shown.exemption.as_deref().and_then(|code| law.exemption(code));
        Ok(PublicSaleConditionsResponse {
            allowed: shown.allowed,
            min_age: shown.min_age,
            age_declaration: shown.age_declaration,
            no_cash: shown.no_cash,
            max_per_order: shown.max_per_order,
            statements: shown.statements.iter().map(|texts| name(texts, locale)).collect(),
            label: label.collect(),
            documents: documents.collect(),
            label_exemption: exemption.map(|one| name(&one.names, locale)),
        })
    }
}
