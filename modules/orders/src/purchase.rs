//! Dựng một lần mua: hỏi giá, giảm giá, phí giao, kiểm liên hệ, địa chỉ, tuổi, cách trả tiền; ra đúng những con số sẽ ghi vào đơn. Không ghi gì. Xem trước
//! (`preview`) và đặt thật đi cùng một đường, nên số người mua thấy là số họ trả; đặt thật thì chỗ nào không ổn cũng là lỗi.

use autoxide_address::api::AddressInput;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::{Date, Timestamp};
use customers::api::AddressChoice;
use modules_money::{Discount, Money, Ratio};
use uuid::Uuid;

use crate::api::{DiscountLine, DiscountOffer, DiscountQuery, ShippingQuery, ShippingRate};
use crate::cart::Buyer;
use crate::entity::method;
use crate::law;
use crate::pricing::{self, Place, PricedLine};
use crate::service::OrderService;
use crate::settings::{self, Shop};
use crate::text::{self, NAME_MAX, NOTE_MAX};
use crate::totals::{self, AMOUNT_MAX, Cut, Draft, Rules, Totals};

const ADDRESS_MAX: usize = 300;
const CODES_MAX: usize = 10;
const CODE_MAX: usize = 100;

/// Nơi giao người mua đưa ra.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Destination {
    /// Một địa chỉ trong sổ của chính khách này.
    Saved(Uuid),
    New {
        recipient_name: Option<String>,
        recipient_phone: Option<String>,
        province_code: String,
        commune_code: String,
        line: String,
    },
}

/// Thứ người mua chọn, ngoài hàng.
#[derive(Clone, Default)]
pub(crate) struct Choices {
    pub name: Option<String>,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub locale: Option<String>,
    pub destination: Option<Destination>,
    /// Mã cách giao.
    pub shipping: Option<String>,
    pub payment_method: Option<String>,
    pub codes: Vec<String>,
    pub note: Option<String>,
    pub confirm_age: bool,
}

/// Thứ chỉ nhân viên có quyền `orders.discount` đặt được.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ByHand {
    pub discount: Option<HandDiscount>,
    /// Phí giao đã gồm thuế, thay cho bảng phí.
    pub shipping_fee_minor: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HandDiscount {
    pub amount_minor: Option<i64>,
    /// `10`, `7.5`.
    pub percent: Option<String>,
    pub label: String,
}

text::hides_personal_data!(Destination);
text::hides_personal_data!(Choices);

/// Ai mua, đã kiểm.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Contact {
    pub name: String,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub locale: Option<String>,
}

/// Nơi giao, đã kiểm, kèm tên tỉnh, xã lúc này.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Address {
    pub name: String,
    pub phone: Option<String>,
    pub country: String,
    pub province_code: String,
    pub province_name: String,
    pub commune_code: String,
    pub commune_name: String,
    pub line: String,
}

text::hides_personal_data!(Contact);
text::hides_personal_data!(Address);

/// Một khoản giảm sẽ ghi vào đơn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Applied {
    pub source: &'static str,
    pub code: Option<String>,
    pub label: String,
    pub amount_minor: i64,
}

/// Một lần mua đã tính xong.
#[derive(Debug, Clone)]
pub(crate) struct Purchase {
    pub currency: Currency,
    pub shop: Shop,
    pub lines: Vec<PricedLine>,
    /// `None`: không dòng nào mua được (chỉ khi xem trước).
    pub totals: Option<Totals>,
    pub taxed_on: Date,
    pub discounts: Vec<Applied>,
    /// Mọi cách giao được; rỗng khi không có gì phải giao.
    pub rates: Vec<ShippingRate>,
    pub shipping: Option<ShippingRate>,
    pub contact: Contact,
    pub address: Option<Address>,
    pub note: Option<String>,
    pub payment_methods: Vec<String>,
    pub payment_method: Option<String>,
    /// Phải đủ chừng này tuổi mới được mua.
    pub min_age: Option<i32>,
    /// Phải có địa chỉ của người mua dù họ tự đến nhận.
    pub asks_address: bool,
    /// Đơn này không bao giờ nhận tiền mặt.
    pub no_cash: bool,
}

/// Bối cảnh của một lần mua.
#[derive(Clone, Copy)]
pub(crate) struct Order<'a> {
    pub place: &'a Place,
    pub buyer: &'a Buyer,
    pub wanted: &'a [(Uuid, i64)],
    pub choices: &'a Choices,
    pub by_hand: Option<&'a ByHand>,
    /// Một nhân viên tự tay nhập, không phải API key hay AI nhập hộ người mua ở trên mạng.
    pub in_person: bool,
    pub locale: Option<&'a str>,
    pub preview: bool,
}

/// Dòng của lần mua như bên giảm giá thấy.
pub(crate) fn discount_lines(lines: &[PricedLine]) -> Vec<DiscountLine> {
    let good = lines.iter().filter(|line| line.obstacle.is_none());
    let rows = good.filter_map(|line| {
        let (info, price) = (line.info.as_ref()?, line.price.as_ref()?);
        Some(DiscountLine {
            variant_id: line.variant_id,
            product_id: info.product_id,
            quantity: line.quantity,
            amount_minor: price.amount_minor.saturating_mul(line.quantity),
            from_price_list: price.price_list_id.is_some(),
        })
    });
    rows.collect()
}

pub(crate) fn hand_discount(
    hand: &HandDiscount,
    currency: Currency,
) -> Result<(String, Discount), Error> {
    let mut problems = Vec::new();
    let label = text::line("discount.label", &hand.label, 1, NAME_MAX, &mut problems);
    let discount = match (hand.amount_minor, &hand.percent) {
        (Some(amount), None) if (1..=AMOUNT_MAX).contains(&amount) => {
            Discount::amount(Money::new(amount, currency)).ok()
        }
        (None, Some(percent)) => {
            // Chỉ số thập phân thường, tối đa hai chữ số lẻ: `10`, `7.5`.
            let digits = percent.chars().all(|c| c.is_ascii_digit() || c == '.');
            let short = percent.split_once('.').is_none_or(|(_, after)| after.len() <= 2);
            let share = format!("{percent}%").parse::<Ratio>().ok();
            share.filter(|_| digits && short).and_then(|share| Discount::percent(share).ok())
        }
        _ => None,
    };
    if discount.is_none() {
        problems.push(FieldError::new(
            "discount",
            "invalid",
            "must have `amount_minor` (1 or more) or `percent` (up to `100`)",
        ));
    }
    text::finish(problems)?;
    let discount = discount.ok_or_else(|| Error::internal("a checked discount is missing"))?;
    Ok((label, discount))
}

impl OrderService {
    pub(crate) async fn purchase(
        &self,
        tenant: &TenantContext,
        order: Order<'_>,
    ) -> Result<Purchase, Error> {
        let Order { place, buyer, wanted, choices, .. } = order;
        if !order.preview && buyer.customer.as_ref().is_some_and(|customer| customer.blocked) {
            // Không nói vì sao: người mua không được biết mình bị chặn từ đây (`customers`).
            return Err(Error::forbidden(
                "orders.not_accepted",
                "This shop cannot take the order. Please contact the shop.",
            ));
        }
        let currency = self.catalog.currency(tenant).await?;
        let shop = settings::shop(&tenant.db().read_latest(), tenant, place.org_id).await?;
        let list = buyer.price_list();
        let mut lines = self.price(tenant, place, currency, list, order.locale, wanted).await?;
        if order.preview {
            self.look_at_stock(tenant, place, &mut lines).await?;
        } else {
            pricing::refuse(&lines)?;
        }
        let good: Vec<PricedLine> =
            lines.iter().filter(|line| line.obstacle.is_none()).cloned().collect();
        let drafts: Vec<_> = good.iter().map(PricedLine::draft).collect();
        let taxed_on = law::today(Timestamp::now());
        let rules = Rules { day: taxed_on, method: shop.tax_method };

        let offers = self.offers(tenant, &order, currency, &lines).await?;
        let mut cuts: Vec<Cut> = offers
            .iter()
            .map(|offer| Cut { discount: offer.discount.clone(), lines: offer.lines.clone() })
            .collect();
        let hand = order.by_hand.and_then(|hand| hand.discount.as_ref());
        let hand = hand.map(|hand| hand_discount(hand, currency)).transpose()?;
        cuts.extend(hand.iter().map(|(_, cut)| Cut { discount: cut.clone(), lines: None }));

        let mut problems = Vec::new();
        let goods = pricing::stocked(
            good.iter()
                .flat_map(|line| &line.parts)
                .map(|part| (part.kind.as_str(), Some(part.variant_id), part.quantity)),
        );
        let (address, contact) =
            self.who_and_where(tenant, &order, !goods.is_empty(), &mut problems).await?;
        let before = match drafts.is_empty() {
            true => None,
            false => Some(totals::total(currency, &drafts, None, &cuts, rules)?),
        };
        let goods: Vec<(Uuid, i64)> = goods.into_iter().collect();
        let mut rates = Vec::new();
        if let (false, Some(before)) = (goods.is_empty(), &before) {
            // Địa chỉ mới chỉ có mã tỉnh lúc xem trước: đủ để tính phí.
            let typed = match &choices.destination {
                Some(Destination::New { province_code, commune_code, .. }) => {
                    Some((province_code.as_str(), commune_code.as_str()))
                }
                _ => None,
            };
            let known = address.as_ref();
            let codes = known
                .map(|known| (known.province_code.as_str(), known.commune_code.as_str()))
                .or(typed);
            let query = ShippingQuery {
                org_id: OrgId::from_uuid(place.org_id),
                currency,
                province_code: codes.map(|(province, _)| province),
                commune_code: codes.map(|(_, commune)| commune).filter(|code| !code.is_empty()),
                goods: &goods,
                goods_minor: before.total_minor,
            };
            rates = self.rates(tenant, query).await?;
        }
        let shipping = self.choose_shipping(&order, &rates, !goods.is_empty(), &mut problems)?;
        let pickup = shipping.as_ref().is_some_and(|rate| rate.pickup);
        let conditions = || lines.iter().filter_map(|line| line.conditions.as_ref());
        // Mua rượu, bia trên mạng: người mua khai tên và địa chỉ cư trú kể cả khi tự đến nhận (NĐ 24/2020/NĐ-CP Điều 6 khoản 1). Hàng số, dịch vụ
        // không có chỗ gõ địa chỉ. Đơn nhân viên tự tay nhập thì không phải người mua khai.
        let asks_address = !order.in_person
            && !goods.is_empty()
            && conditions().any(|rules| rules.age_declaration);
        let delivered = shipping.is_some() && !pickup;
        let must_have_address = delivered || (asks_address && shipping.is_some());
        // Có gửi địa chỉ mà sai thì lỗi của nó đã ghi ở trên.
        let nowhere = address.is_none() && choices.destination.is_none();
        if !order.preview && must_have_address && nowhere {
            problems.push(match delivered {
                true => FieldError::new("address", "required", "is required for delivery"),
                false => FieldError::new(
                    "address",
                    "required",
                    "is required to buy these goods, also when you fetch them",
                ),
            });
        }
        if !order.preview && delivered && address.as_ref().is_some_and(|to| to.phone.is_none()) {
            problems.push(FieldError::new(
                "phone",
                "required",
                "is required for delivery: the carrier calls it",
            ));
        }
        let address = address.filter(|_| !pickup || asks_address);
        let fee = shipping.as_ref().map(|rate| Draft {
            amount_minor: rate.fee_minor,
            tax_category: Some(shop.shipping_tax_category.clone()),
        });
        let totals = match (before, &fee) {
            (Some(_), Some(fee)) => {
                Some(totals::total(currency, &drafts, Some(fee), &cuts, rules)?)
            }
            (before, _) => before,
        };
        let labels = offers
            .into_iter()
            .map(|offer| ("offer", offer.code, offer.label))
            .chain(hand.map(|(label, _)| ("manual", None, label)));
        let taken = totals.as_ref().map(|totals| totals.discounts.clone()).unwrap_or_default();
        let discounts = labels.zip(taken).map(|((source, code, label), amount_minor)| Applied {
            source,
            code: code.map(|code| code.chars().take(CODE_MAX).collect()),
            label: label.chars().take(NAME_MAX).collect(),
            amount_minor,
        });
        let discounts = discounts.collect();

        let note = text::note("note", choices.note.as_deref(), NOTE_MAX, &mut problems);
        let ages = lines.iter().filter_map(|line| line.conditions.as_ref()?.min_age);
        let min_age = ages.max();
        let mut payment_methods = self.payment_methods(tenant, place.org_id, &shop).await?;
        // Luật cấm tiền mặt khi bán TRÊN MẠNG. Nhân viên nhập đơn cho người đến lấy tại cửa hàng là bán tại chỗ; nhập để giao đi thì không.
        let at_the_shop = order.in_person && pickup;
        let no_cash = !at_the_shop && conditions().any(|rules| rules.no_cash);
        if no_cash {
            payment_methods.retain(|one| one != method::COD);
        }
        let payment_method = choices.payment_method.clone();
        match &payment_method {
            Some(chosen) if !payment_methods.contains(chosen) => problems.push(FieldError::new(
                "payment_method",
                "not_offered",
                "is not offered by this shop",
            )),
            None if !order.preview => {
                problems.push(FieldError::new("payment_method", "required", "is required"));
            }
            _ => {}
        }
        text::finish(problems)?;
        if let (false, Some(age), false) = (order.preview, min_age, choices.confirm_age) {
            return Err(Error::conflict(
                "orders.age_not_confirmed",
                "Something in this order may only be sold to people aged {age} or more: the buyer has to confirm it.",
            )
            .with_param("age", age));
        }
        Ok(Purchase {
            currency,
            shop,
            lines,
            totals,
            taxed_on,
            discounts,
            rates,
            shipping,
            contact,
            address,
            note,
            payment_methods,
            payment_method,
            min_age,
            asks_address,
            no_cash,
        })
    }

    /// Các khoản giảm của module đã cắm vào, với số dòng tính theo các dòng mua được.
    async fn offers(
        &self,
        tenant: &TenantContext,
        order: &Order<'_>,
        currency: Currency,
        lines: &[PricedLine],
    ) -> Result<Vec<DiscountOffer>, Error> {
        let codes = checked_codes(&order.choices.codes)?;
        let Some(plug) = self.plugs.discounts() else {
            if codes.is_empty() || order.preview {
                return Ok(Vec::new());
            }
            return Err(Error::conflict(
                "orders.no_discount_codes",
                "This shop has no discount codes.",
            ));
        };
        let lines = discount_lines(lines);
        if lines.is_empty() {
            return Ok(Vec::new());
        }
        let query = DiscountQuery {
            org_id: OrgId::from_uuid(order.place.org_id),
            currency,
            customer_id: order.buyer.customer.as_ref().map(|customer| customer.id),
            lines: &lines,
            codes: &codes,
            preview: order.preview,
        };
        plug.offers(tenant, query).await
    }

    fn choose_shipping(
        &self,
        order: &Order<'_>,
        rates: &[ShippingRate],
        needed: bool,
        problems: &mut Vec<FieldError>,
    ) -> Result<Option<ShippingRate>, Error> {
        if !needed {
            return Ok(None);
        }
        let hand = order.by_hand.and_then(|hand| hand.shipping_fee_minor);
        if let Some(fee) = hand {
            text::range("shipping_fee_minor", fee, 0, AMOUNT_MAX, problems);
        }
        let chosen = match &order.choices.shipping {
            Some(code) => {
                let found = rates.iter().find(|rate| rate.code == *code).cloned();
                if found.is_none() {
                    problems.push(FieldError::new(
                        "shipping_method",
                        "not_offered",
                        "is not offered for this address",
                    ));
                }
                found
            }
            // Nhân viên gõ phí tay thì không cần cách giao có sẵn nào.
            None if hand.is_some() => Some(ShippingRate::new("manual", "", 0)),
            None if order.preview => None,
            None if rates.is_empty() => {
                return Err(Error::conflict(
                    "orders.no_shipping_method",
                    "This shop has no way to deliver to this address.",
                ));
            }
            None => {
                problems.push(FieldError::new("shipping_method", "required", "is required"));
                None
            }
        };
        Ok(chosen.map(|rate| ShippingRate { fee_minor: hand.unwrap_or(rate.fee_minor), ..rate }))
    }

    /// Cách trả tiền cửa hàng `org` nhận lúc này.
    pub(crate) async fn payment_methods(
        &self,
        tenant: &TenantContext,
        org: Uuid,
        shop: &Shop,
    ) -> Result<Vec<String>, Error> {
        let mut methods = Vec::new();
        if shop.cod {
            methods.push(method::COD.to_owned());
        }
        if shop.bank_transfer {
            methods.push(method::BANK_TRANSFER.to_owned());
        }
        for gateway in self.plugs.gateways() {
            if gateway.ready(tenant, OrgId::from_uuid(org)).await? {
                methods.push(gateway.name().to_owned());
            }
        }
        Ok(methods)
    }

    async fn who_and_where(
        &self,
        tenant: &TenantContext,
        order: &Order<'_>,
        physical: bool,
        problems: &mut Vec<FieldError>,
    ) -> Result<(Option<Address>, Contact), Error> {
        let choices = order.choices;
        let customer = order.buyer.customer.as_ref();
        // Không gửi thì lấy của hồ sơ; hồ sơ là của chính người mua hay do nhân viên đã chọn đúng khách.
        let name = choices.name.as_deref().or(customer.map(|customer| customer.name.as_str()));
        let email = text::email("email", choices.email.as_deref(), problems)
            .or_else(|| customer.and_then(|customer| customer.email.clone()));
        let phone = text::phone("phone", choices.phone.as_deref(), problems)
            .or_else(|| customer.and_then(|customer| customer.phone.clone()));
        let locale = text::locale("locale", choices.locale.as_deref(), problems)
            .or_else(|| customer.and_then(|customer| customer.locale.clone()));
        let name = match (name, order.preview) {
            (Some(name), _) => text::line("name", name, 1, NAME_MAX, problems),
            (None, true) => String::new(),
            (None, false) => {
                problems.push(FieldError::new("name", "required", "is required"));
                String::new()
            }
        };
        if !order.preview && email.is_none() && phone.is_none() {
            problems.push(FieldError::new(
                "phone",
                "required",
                "is required when there is no email address",
            ));
        }
        let contact = Contact { name, email, phone, locale };
        if !physical {
            return Ok((None, contact));
        }
        let address = match &choices.destination {
            None => None,
            Some(Destination::Saved(id)) => {
                let saved = match customer {
                    Some(customer) => {
                        let which = AddressChoice::Id(*id);
                        self.customers.address(tenant, customer.id, which).await?
                    }
                    None => None,
                };
                let Some(saved) = saved else {
                    problems.push(FieldError::new(
                        "address.saved_id",
                        "not_found",
                        "is not one of the addresses of this customer",
                    ));
                    return Ok((None, contact));
                };
                // Kiểm lại: tỉnh, xã của địa chỉ cũ có thể đã bị sáp nhập.
                let input = AddressInput::new(
                    saved.country,
                    saved.province_code,
                    saved.commune_code,
                    saved.line,
                );
                let phone = saved.recipient_phone.or_else(|| contact.phone.clone());
                self.checked_place(input, saved.recipient_name, phone, problems).await?
            }
            // Đang gõ dở lúc xem trước: đủ mã tỉnh để tính phí, chưa phải lỗi.
            Some(Destination::New { commune_code, line, .. })
                if order.preview && (commune_code.is_empty() || line.is_empty()) =>
            {
                None
            }
            Some(Destination::New {
                recipient_name,
                recipient_phone,
                province_code,
                commune_code,
                line,
            }) => {
                let field = "address.recipient_name";
                let name = text::optional(field, recipient_name.as_deref(), NAME_MAX, problems)
                    .unwrap_or_else(|| contact.name.clone());
                let field = "address.recipient_phone";
                let phone = text::phone(field, recipient_phone.as_deref(), problems)
                    .or_else(|| contact.phone.clone());
                let line = text::line("address.line", line, 1, ADDRESS_MAX, problems);
                let (province, commune) = (province_code.clone(), commune_code.clone());
                let input = AddressInput::new("VN", province, commune, line);
                self.checked_place(input, name, phone, problems).await?
            }
        };
        Ok((address, contact))
    }

    pub(crate) async fn checked_place(
        &self,
        input: AddressInput,
        name: String,
        phone: Option<String>,
        problems: &mut Vec<FieldError>,
    ) -> Result<Option<Address>, Error> {
        match self.addresses.validate(input, "address.", None).await? {
            Ok(found) => Ok(Some(Address {
                name,
                phone,
                country: found.country,
                province_code: found.province_code,
                province_name: found.province_name,
                commune_code: found.commune_code,
                commune_name: found.commune_name,
                line: found.line,
            })),
            Err(more) => {
                // Độ dài của `line` đã có lỗi của module này.
                problems.extend(more.into_iter().filter(|one| one.field != "address.line"));
                Ok(None)
            }
        }
    }
}

/// Mã giảm giá người mua gõ: bỏ khoảng trắng, bỏ mã trùng, không quá nhiều.
fn checked_codes(codes: &[String]) -> Result<Vec<String>, Error> {
    let mut found: Vec<String> = Vec::new();
    for code in codes.iter().map(|code| code.trim()).filter(|code| !code.is_empty()) {
        if !found.iter().any(|one| one == code) {
            found.push(code.to_owned());
        }
    }
    let long = found.iter().any(|code| code.chars().count() > CODE_MAX);
    if found.len() > CODES_MAX || long {
        let problem = FieldError::new(
            "discount_codes",
            "length",
            "must be at most {max} codes of at most {length} characters",
        );
        let problem = problem.with_param("max", CODES_MAX).with_param("length", CODE_MAX);
        return Err(Error::validation(vec![problem]));
    }
    Ok(found)
}
