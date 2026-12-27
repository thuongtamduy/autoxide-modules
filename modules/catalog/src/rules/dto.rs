//! Quy tắc và căn cứ khi trả ra ngoài, dùng chung cho REST và MCP. Dòng `///` vào tài liệu OpenAPI (tiếng Anh).

use autoxide_kernel::error::Error;
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Date;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::applied::{Basis, Duty};
use super::entity::{CategoryGroup, Rule};
use super::pack::{self, Group, Names, ReadFrom, Require, When};
use super::service::CategoryRules;

/// Why a rule exists.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct RuleBasisResponse {
    /// `law`, or `shop` for a rule the shop set itself.
    #[schema(example = "law")]
    kind: String,
    /// Title of the law, in Vietnamese; `null` for a rule of the shop.
    #[schema(example = "Nghị định 37/2026/NĐ-CP")]
    document: Option<String>,
    /// Article, clause and point.
    #[schema(example = "Điều 42 khoản 1 điểm c")]
    article: Option<String>,
    /// Where to read the law.
    url: Option<String>,
    /// `false`: this program's rule was written from a copy of the law, not yet compared with the official text.
    verified: Option<bool>,
    /// The reason the shop gave.
    reason: Option<String>,
}

impl RuleBasisResponse {
    pub(crate) fn of(basis: &Basis) -> Result<Self, Error> {
        Ok(match basis {
            Basis::Law { source, article } => {
                let source = pack::law()?.source(source);
                RuleBasisResponse {
                    kind: "law".to_owned(),
                    document: source.map(|source| source.title.clone()),
                    article: Some(article.clone()),
                    url: source.map(|source| source.url.clone()),
                    verified: source.map(|source| source.read == ReadFrom::Original),
                    reason: None,
                }
            }
            Basis::Shop { reason, .. } => RuleBasisResponse {
                kind: "shop".to_owned(),
                document: None,
                article: None,
                url: None,
                verified: None,
                reason: Some(reason.clone()),
            },
        })
    }
}

/// A rule products must meet.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct SaleRuleResponse {
    /// Its code in the law pack, or the id of the rule of the shop.
    #[schema(example = "goods-origin")]
    code: String,
    /// `attribute` (a value buyers must be told), `statement` (a sentence buyers must see), `document`, `min_age`,
    /// `age_declaration` (visitors state their name and age before they see the goods online), `no_cash` (no cash for an order placed
    /// online), `max_per_order`, `ban`, `picture` (the product needs one) or `one_of` (the category must also be in one of `groups`).
    #[schema(example = "attribute")]
    kind: String,
    /// What it asks, per language. The text of the law itself is in Vietnamese.
    names: Names,
    /// For `attribute`: codes of attributes, one of which must have a value.
    attributes: Vec<String>,
    /// For `statement`: the sentence, per language.
    statement: Option<Names>,
    /// For `document`: its kind.
    document_kind: Option<String>,
    /// For `document`: buyers see its number, issuer and dates.
    public: Option<bool>,
    /// For `min_age`: buyers must be at least this old.
    years: Option<i32>,
    /// For `max_per_order`: how many of the product one order may have.
    quantity: Option<i64>,
    /// For `ban`: only selling online is prohibited.
    online_only: Option<bool>,
    /// For `ban`: the goods may not be shown online either, so their pages close.
    no_display: Option<bool>,
    /// For `one_of`: codes of groups.
    groups: Vec<String>,
    /// First day it applies here (Vietnam time). A rule may start earlier than the law it comes from; `names` then says so.
    effective_from: Date,
    /// Last day it applies; `null`: no end is set.
    effective_to: Option<Date>,
    basis: RuleBasisResponse,
}

impl SaleRuleResponse {
    pub(crate) fn of(duty: &Duty) -> Result<Self, Error> {
        let mut response = SaleRuleResponse {
            code: duty.code.clone(),
            kind: String::new(),
            names: duty.names.clone(),
            attributes: Vec::new(),
            statement: None,
            document_kind: None,
            public: None,
            years: None,
            quantity: None,
            online_only: None,
            no_display: None,
            groups: Vec::new(),
            effective_from: duty.from,
            effective_to: duty.to,
            basis: RuleBasisResponse::of(&duty.basis)?,
        };
        response.kind = duty.require.kind().to_owned();
        match &duty.require {
            Require::Attribute { fields } => response.attributes = fields.clone(),
            Require::Statement { texts } => response.statement = Some(texts.clone()),
            Require::Document { kind, public } => {
                response.document_kind = Some(kind.clone());
                response.public = Some(*public);
            }
            Require::MinAge { years } => response.years = Some(*years),
            Require::MaxPerOrder { quantity } => response.quantity = Some(*quantity),
            Require::Ban { online_only, no_display } => {
                response.online_only = Some(*online_only);
                response.no_display = Some(*no_display);
            }
            Require::Picture | Require::AgeDeclaration | Require::NoCash => {}
            Require::OneOf { groups } => response.groups = groups.clone(),
        }
        Ok(response)
    }
}

/// One thing the law says the label of a group of goods must have.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct LabelItemResponse {
    /// Its letter in the law.
    #[schema(example = "d")]
    point: String,
    /// The words of the law, in Vietnamese.
    #[schema(example = "Thành phần hoặc thành phần định lượng")]
    text: String,
    /// Codes of the attributes that hold it.
    attributes: Vec<String>,
    /// `always`: a product cannot be on sale without it; `if_any`: only when the goods have it, so check yourself; `per_item`: differs
    /// by batch or piece (dates, serial numbers), so an online shop need not publish it; `name`: the name of the product.
    #[schema(example = "always")]
    when: String,
}

/// A group of goods of the law pack, in short.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct LawGroupSummary {
    #[schema(example = "label-02")]
    code: String,
    /// Number in the annex on labels; `null` for a group another law makes.
    number: Option<i32>,
    names: Names,
    /// Being in it settles which label group the goods are in.
    classifies: bool,
    /// Groups whose rules it has too.
    includes: Vec<String>,
}

impl From<&Group> for LawGroupSummary {
    fn from(group: &Group) -> Self {
        LawGroupSummary {
            code: group.code.clone(),
            number: group.number,
            names: group.names.clone(),
            classifies: group.classifies,
            includes: group.includes.clone(),
        }
    }
}

/// A group of goods of the law pack with its rules.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct LawGroupResponse {
    group: LawGroupSummary,
    /// Its own rules; those of the groups it includes are with them.
    rules: Vec<SaleRuleResponse>,
    /// What its label must have, in the words of the law.
    label: Vec<LabelItemResponse>,
}

impl LawGroupResponse {
    pub(crate) fn of(group: &Group) -> Result<Self, Error> {
        let rules = group.rules.iter().map(|rule| SaleRuleResponse::of(&Duty::of_law(rule)));
        let label = group.items.iter().map(|item| LabelItemResponse {
            point: item.point.clone(),
            text: item.text.clone(),
            attributes: item.fields.clone(),
            when: match item.when {
                When::Always => "always",
                When::IfAny => "if_any",
                When::PerItem => "per_item",
                When::Name => "name",
            }
            .to_owned(),
        });
        Ok(LawGroupResponse {
            group: group.into(),
            rules: rules.collect::<Result<_, _>>()?,
            label: label.collect(),
        })
    }
}

/// A law the pack was written from.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct LawSourceResponse {
    #[schema(example = "Nghị định 37/2026/NĐ-CP")]
    title: String,
    url: String,
    /// `false`: read from a copy, not yet compared with the official text.
    verified: bool,
}

/// A code of the law pack with its names.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct LawTermResponse {
    code: String,
    names: Names,
    /// Where the law says it; `null` when no single article does.
    article: Option<String>,
}

/// The rules of law this server applies.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct LawPackResponse {
    /// `false`: the operator of the server turned the pack off (`APP_CATALOG_LAW_PACK`); only rules of the shop apply.
    enabled: bool,
    #[schema(example = "2026-12-23")]
    version: String,
    /// Who read the laws, and when. The pack is not legal advice.
    reviewed: String,
    sources: Vec<LawSourceResponse>,
    /// Rules every physical product must meet.
    goods: Vec<SaleRuleResponse>,
    /// Groups to put categories in.
    groups: Vec<LawGroupSummary>,
    /// Kinds of documents the pack knows; you can add others.
    document_kinds: Vec<LawTermResponse>,
    /// Reasons for which goods need no label, for `label-exemption` of a product.
    exemptions: Vec<LawTermResponse>,
}

impl LawPackResponse {
    pub(crate) fn of(enabled: bool) -> Result<Self, Error> {
        let law = pack::law()?;
        let goods = law.goods.iter().chain([&law.classification]);
        let goods = goods.map(|rule| SaleRuleResponse::of(&Duty::of_law(rule)));
        let sources = law.sources.iter().map(|source| LawSourceResponse {
            title: source.title.clone(),
            url: source.url.clone(),
            verified: source.read == ReadFrom::Original,
        });
        let kinds = law.document_kinds.iter().map(|kind| LawTermResponse {
            code: kind.code.clone(),
            names: kind.names.clone(),
            article: None,
        });
        let exemptions = law.exemptions.iter().map(|one| LawTermResponse {
            code: one.code.clone(),
            names: one.names.clone(),
            article: law.source(&one.source).map(|law| format!("{}, {}", law.title, one.article)),
        });
        Ok(LawPackResponse {
            enabled,
            version: law.version.clone(),
            reviewed: law.reviewed.clone(),
            sources: sources.collect(),
            goods: goods.collect::<Result<_, _>>()?,
            groups: law.groups.iter().map(LawGroupSummary::from).collect(),
            document_kinds: kinds.collect(),
            exemptions: exemptions.collect(),
        })
    }
}

/// A rule the shop set itself.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ShopRuleResponse {
    id: Uuid,
    /// The unit whose products (and those of the units below) follow it.
    org_id: Uuid,
    /// The category whose products follow it, with the categories below; `null`: every product.
    category_id: Option<Uuid>,
    rule: SaleRuleResponse,
}

impl ShopRuleResponse {
    pub(crate) fn of(rule: &Rule) -> Result<Self, Error> {
        Ok(ShopRuleResponse {
            id: rule.id,
            org_id: rule.org_id,
            category_id: rule.category_id,
            rule: SaleRuleResponse::of(&Duty::of_shop(rule)?)?,
        })
    }
}

/// A category in a group of the law pack.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CategoryGroupResponse {
    /// The category put in the group: this one or one above it.
    category_id: Uuid,
    /// The unit whose products (and those of the units below) follow it.
    org_id: Uuid,
    #[schema(example = "label-02")]
    group: String,
    names: Names,
}

impl CategoryGroupResponse {
    fn of(row: CategoryGroup) -> Result<Self, Error> {
        let group = pack::law()?.group(&row.group_code);
        Ok(CategoryGroupResponse {
            category_id: row.category_id,
            org_id: row.org_id,
            names: group.map(|group| group.names.clone()).unwrap_or_default(),
            group: row.group_code,
        })
    }
}

/// The rules products of a category follow, besides those for all goods. Those of the categories above it are here too.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CategoryRulesResponse {
    groups: Vec<CategoryGroupResponse>,
    /// Rules the shop set itself.
    rules: Vec<ShopRuleResponse>,
}

impl CategoryRulesResponse {
    pub(crate) fn of(found: CategoryRules) -> Result<Self, Error> {
        let groups = found.groups.into_iter().map(CategoryGroupResponse::of);
        Ok(CategoryRulesResponse {
            groups: groups.collect::<Result<_, _>>()?,
            rules: found.rules.iter().map(ShopRuleResponse::of).collect::<Result<_, _>>()?,
        })
    }
}
