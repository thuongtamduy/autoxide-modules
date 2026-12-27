//! THỨ TỰ ƯU TIÊN giữa các loại giá: [`decide`] là chỗ duy nhất quyết người mua trả giá nào. Hàm thuần, không chạm database.
//!
//! 1. **Bảng giá của nhóm khách** chỉ thắng khi nó THẤP HƠN giá mọi người đang mua tại nút đó, so hai giá đã gồm thuế. Không ai trong nhóm trả
//!    cao hơn người ngoài, và không bán cao hơn giá niêm yết (Luật Giá 16/2023/QH15 Điều 29). Giá sỉ chưa gồm thuế thì cộng thuế của NGÀY HỎI rồi
//!    so: mức thuế tăng (8% về 10%) mà giá sỉ thành cao hơn thì từ ngày đó nó thôi áp dụng.
//! 2. **Nút gần nút bán hơn thắng**: cửa hàng → chi nhánh → cả khách.
//! 3. Cùng nút: **giá tạm thời thắng giá lâu dài**.
//! 4. Cùng loại: **bắt đầu sau thắng**. Giá niêm yết là giá lâu dài ở nút của sản phẩm.
//!
//! Ở đây chỉ so sánh số nguyên cùng tiền tệ; giá gồm thuế đã tính sẵn ở `resolve.rs`.

use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::compare_at;

/// Một giá có thể áp dụng tại nút bán.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Offer {
    /// Giá đặt riêng; `None`: giá niêm yết.
    pub plan_id: Option<Uuid>,
    pub org_id: Uuid,
    /// Số bậc từ nút bán lên nút của giá; 0 là chính nút bán.
    pub distance: usize,
    /// Thuộc bảng giá đang hỏi.
    pub price_list_id: Option<Uuid>,
    pub temporary: bool,
    /// `None`: từ xưa.
    pub since: Option<Timestamp>,
    /// Tới trước lúc này.
    pub until: Option<Timestamp>,
    pub amount_minor: i64,
    pub tax_included: bool,
    /// Giá này khi gồm thuế, theo ngày hỏi; `None`: không biết thuế của hàng.
    pub with_tax_minor: Option<i64>,
    /// Giá gạch đã gõ (giá niêm yết).
    pub typed_minor: Option<i64>,
    /// Giá áp dụng thật ngay trước (giá tạm thời).
    pub before_minor: Option<i64>,
}

/// Lúc hỏi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum When {
    At(Timestamp),
    /// Ngay trước lúc này: giá bắt đầu đúng lúc này chưa tính, giá kết thúc đúng lúc này còn tính.
    Before(Timestamp),
}

impl Offer {
    fn applies(&self, when: When) -> bool {
        match when {
            // Giá niêm yết đang có là đang áp dụng, dù đồng hồ của máy chủ này chậm hơn máy vừa ghi nó một chút.
            When::At(_) if self.plan_id.is_none() => true,
            When::At(at) => {
                self.since.is_none_or(|since| since <= at)
                    && self.until.is_none_or(|until| until > at)
            }
            When::Before(at) => {
                self.since.is_none_or(|since| since < at)
                    && self.until.is_none_or(|until| until >= at)
            }
        }
    }
}

/// Giá `one` có thấp hơn `other` không. `None`: khác cách gồm thuế mà không biết thuế, không so được.
fn is_lower(one: &Offer, other: &Offer) -> Option<bool> {
    match (one.with_tax_minor, other.with_tax_minor) {
        (Some(one), Some(other)) => Some(one < other),
        _ => (one.tax_included == other.tax_included)
            .then_some(one.amount_minor < other.amount_minor),
    }
}

/// Giá người mua trả, và vì sao.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Decision {
    pub offer: Offer,
    pub compare_at_minor: Option<i64>,
    /// Đang trả giá tạm thời: giá sẽ trả nếu không có giá tạm thời nào, đã gồm thuế. Không phải để hiện.
    pub regular_minor: Option<i64>,
}

/// Giá mạnh nhất trong `offers` theo luật 2–4.
fn strongest<'a>(offers: impl Iterator<Item = &'a Offer>, when: When) -> Option<&'a Offer> {
    offers.filter(|offer| offer.applies(when)).max_by_key(|offer| {
        // Hai giá bằng nhau ở mọi điều trên không thể cùng tồn tại (`changes.rs` từ chối); ID để kết quả luôn như nhau.
        (std::cmp::Reverse(offer.distance), offer.temporary, offer.since, offer.plan_id)
    })
}

/// Giá mọi người mua trả (không xét bảng giá). `regular`: bỏ qua giá tạm thời.
pub(crate) fn for_everyone(offers: &[Offer], when: When, regular: bool) -> Option<&Offer> {
    let open = offers.iter().filter(|offer| offer.price_list_id.is_none());
    strongest(open.filter(|offer| !(regular && offer.temporary)), when)
}

/// Giá lâu dài đang áp dụng cho bảng giá `price_list`; bảng chưa có giá riêng (hay `None`) thì giá lâu dài của mọi người. Lệnh tăng / giảm
/// theo số tiền cộng vào giá này.
pub(crate) fn regular(
    offers: &[Offer],
    price_list: Option<Uuid>,
    now: Timestamp,
) -> Option<&Offer> {
    let lasting = offers.iter().filter(|offer| !offer.temporary);
    let own = price_list.and_then(|list| {
        strongest(lasting.filter(|offer| offer.price_list_id == Some(list)), When::At(now))
    });
    own.or_else(|| for_everyone(offers, When::At(now), true))
}

/// Giá người mua trả lúc `when`. Không có giá cho mọi người thì không bán, dù bảng giá có giá.
pub(crate) fn decide(offers: &[Offer], when: When) -> Option<Decision> {
    let everyone = for_everyone(offers, when, false)?;
    let listed = offers.iter().filter(|offer| offer.price_list_id.is_some());
    // Giá không so được coi như không có, để nó không che giá khác của bảng còn dùng được. Giá so được mà cao hơn thì khác: người đặt nó (cửa hàng,
    // đợt tạm thời) đã quyết thay giá kia, nên không lùi về giá kia mà về giá mọi người.
    let listed = strongest(listed.filter(|offer| is_lower(offer, everyone).is_some()), when);
    let cheaper = listed.filter(|listed| is_lower(listed, everyone) == Some(true));
    let (offer, charged) = match cheaper {
        // Giá người ngoài nhóm đang trả là giá áp dụng thật. Khác cách gồm thuế thì không gạch: hai số đứng cạnh nhau làm người mua hiểu sai mức
        // giảm.
        Some(listed) => {
            let same = listed.tax_included == everyone.tax_included;
            (listed, same.then_some(everyone.amount_minor))
        }
        None => (everyone, everyone.before_minor),
    };
    let compare_at_minor =
        compare_at::shown(compare_at::TYPED, offer.typed_minor, charged, offer.amount_minor);
    // Tính lại từ các giá lâu dài chứ không lấy giá ghi trong sổ: sổ ghi chậm một nhịp, và không ghi khi lúc đợt bắt đầu hàng chưa bán.
    // Giá lâu dài bị hạ trong lúc đợt giảm đang chạy thì vẫn đo từ giá đã thu thật trước đợt.
    let regular_minor = match offer.temporary {
        true => lasting(offers, when).max(offer.before_minor.filter(|_| offer.tax_included)),
        false => None,
    };
    Some(Decision { offer: offer.clone(), compare_at_minor, regular_minor })
}

fn lasting(offers: &[Offer], when: When) -> Option<i64> {
    let lasting: Vec<Offer> = offers.iter().filter(|offer| !offer.temporary).cloned().collect();
    let offer = decide(&lasting, when)?.offer;
    // Không biết thuế thì `orders` cũng tính như không chịu thuế.
    Some(offer.with_tax_minor.unwrap_or(offer.amount_minor))
}

/// Lúc gần nhất sau `now` mà một giá bắt đầu hay kết thúc.
pub(crate) fn next_change(offers: &[Offer], now: Timestamp) -> Option<Timestamp> {
    let edges = offers.iter().flat_map(|offer| [offer.since, offer.until]);
    edges.flatten().filter(|edge| *edge > now).min()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(minute: i8) -> Timestamp {
        Timestamp::from_utc(2030, 1, 1, 8, minute, 0).unwrap()
    }

    fn offer(amount_minor: i64, distance: usize) -> Offer {
        Offer {
            plan_id: Some(Uuid::from_u128(1)),
            org_id: Uuid::nil(),
            distance,
            price_list_id: None,
            temporary: false,
            since: None,
            until: None,
            amount_minor,
            tax_included: true,
            with_tax_minor: Some(amount_minor),
            typed_minor: None,
            before_minor: None,
        }
    }

    fn list(amount: i64, distance: usize) -> Offer {
        Offer { plan_id: None, ..offer(amount, distance) }
    }

    fn sale(amount: i64, distance: usize, from: i8, to: i8) -> Offer {
        Offer {
            temporary: true,
            since: Some(at(from)),
            until: Some(at(to)),
            ..offer(amount, distance)
        }
    }

    fn since(offer: Offer, minute: i8) -> Offer {
        Offer { since: Some(at(minute)), ..offer }
    }

    fn group(offer: Offer) -> Offer {
        Offer { price_list_id: Some(Uuid::from_u128(9)), ..offer }
    }

    /// Giá để đo mức giảm: luôn có khi đang trả giá tạm thời, dù giá gạch không có; đúng của người mua này, kể cả người trong nhóm có bảng giá.
    #[test]
    fn gia_truoc_dot_tam_thoi() {
        let of = |offers: &[Offer]| decide(offers, When::At(at(10))).unwrap().regular_minor;
        assert_eq!(of(&[list(200, 2)]), None, "đang trả giá lâu dài");
        // Sổ chưa ghi giá trước đợt.
        assert_eq!(of(&[list(200, 2), sale(100, 2, 0, 20)]), Some(200));
        assert_eq!(of(&[list(200, 2), offer(180, 0), sale(100, 0, 0, 20)]), Some(180));
        // Đợt trước 120 vừa hết, đợt này 110: vẫn đo từ giá lâu dài.
        let ended = Offer { before_minor: Some(200), ..sale(120, 2, 0, 5) };
        let now = Offer { before_minor: Some(120), ..sale(110, 2, 5, 20) };
        assert_eq!(of(&[list(200, 2), ended, now]), Some(200));
        // Giá lâu dài bị hạ giữa đợt: người ta đã trả 200.
        let running = Offer { before_minor: Some(200), ..sale(100, 2, 0, 20) };
        assert_eq!(of(&[list(110, 2), running]), Some(200));
        // Giá tạm thời của bảng giá: đo từ giá lâu dài của chính bảng đó.
        let own = [list(250, 2), group(offer(200, 2)), group(sale(100, 2, 0, 20))];
        assert_eq!(of(&own), Some(200));
        assert_eq!(of(&[list(250, 2), group(sale(100, 2, 0, 20))]), Some(250));
        // Giá sỉ chưa gồm thuế: trả số đã gồm thuế.
        let untaxed =
            Offer { tax_included: false, with_tax_minor: Some(216), ..group(offer(200, 2)) };
        let cheap =
            Offer { tax_included: false, with_tax_minor: Some(108), ..group(sale(100, 2, 0, 20)) };
        assert_eq!(of(&[list(250, 2), untaxed, cheap]), Some(216));
    }

    /// Bảng thứ tự ưu tiên: mỗi dòng là các giá cùng có, và giá phải ra lúc 08:10. Giá niêm yết ở nút cách nút bán 2 bậc.
    #[test]
    fn bang_uu_tien() {
        let untaxed = |offer: Offer| Offer { tax_included: false, with_tax_minor: None, ..offer };
        let with_tax = |offer: Offer, with_tax: i64| Offer {
            tax_included: false,
            with_tax_minor: Some(with_tax),
            ..offer
        };
        for (why, offers, expected) in [
            ("chỉ có giá niêm yết", vec![list(100, 2)], Some(100)),
            ("nút gần thắng, dù cao hơn", vec![list(100, 2), offer(110, 1)], Some(110)),
            ("cửa hàng thắng chi nhánh", vec![list(100, 2), offer(90, 1), offer(95, 0)], Some(95)),
            (
                "giá riêng của cửa hàng thắng đợt giảm ở nút trên",
                vec![list(100, 2), sale(70, 2, 0, 20), offer(95, 0)],
                Some(95),
            ),
            (
                "cùng nút: tạm thời thắng lâu dài, dù lâu dài bắt đầu sau",
                vec![list(100, 2), sale(70, 0, 0, 20), since(offer(95, 0), 5)],
                Some(70),
            ),
            (
                "cùng nút: tạm thời thắng cả khi cao hơn",
                vec![list(100, 2), sale(120, 2, 0, 20)],
                Some(120),
            ),
            (
                "lâu dài: bắt đầu sau thắng",
                vec![list(100, 0), since(offer(90, 0), 3), since(offer(80, 0), 7)],
                Some(80),
            ),
            (
                "giá niêm yết sửa tay sau giá hẹn giờ",
                vec![since(list(105, 0), 8), since(offer(80, 0), 7)],
                Some(105),
            ),
            (
                "chưa tới giờ",
                vec![list(100, 0), since(offer(80, 0), 11), sale(70, 0, 11, 20)],
                Some(100),
            ),
            ("giá niêm yết vừa đặt ở máy chạy nhanh hơn", vec![since(list(105, 0), 11)], Some(105)),
            ("đúng lúc bắt đầu là đã áp dụng", vec![list(100, 0), sale(70, 0, 10, 20)], Some(70)),
            ("đúng lúc kết thúc là hết", vec![list(100, 0), sale(70, 0, 0, 10)], Some(100)),
            (
                "hai đợt nối nhau",
                vec![list(100, 0), sale(70, 0, 0, 10), sale(60, 0, 10, 20)],
                Some(60),
            ),
            (
                "bảng giá thấp hơn thì thắng, dù ở nút xa hơn",
                vec![list(100, 2), offer(95, 0), group(offer(80, 2))],
                Some(80),
            ),
            (
                "bảng giá cao hơn giá mọi người thì thôi",
                vec![list(100, 2), sale(70, 0, 0, 20), group(offer(80, 0))],
                Some(70),
            ),
            (
                "bảng giá bằng giá mọi người thì thôi",
                vec![list(100, 0), group(offer(100, 0))],
                Some(100),
            ),
            (
                "trong bảng giá: nút gần thắng",
                vec![list(100, 2), group(offer(80, 2)), group(offer(90, 0))],
                Some(90),
            ),
            (
                "trong bảng giá: tạm thời thắng",
                vec![list(100, 0), group(offer(80, 0)), group(sale(75, 0, 0, 20))],
                Some(75),
            ),
            (
                "bảng giá chưa thuế, không biết thuế: không so được, bỏ",
                vec![list(100, 0), group(untaxed(offer(80, 0)))],
                Some(100),
            ),
            (
                "giá không so được không che giá khác của bảng",
                vec![list(100, 0), group(offer(97, 0)), group(untaxed(sale(89, 0, 0, 20)))],
                Some(97),
            ),
            (
                "giá so được mà cao hơn thì vẫn thay giá khác của bảng: về giá mọi người",
                vec![list(100, 0), group(offer(97, 0)), group(with_tax(sale(92, 0, 0, 20), 101))],
                Some(100),
            ),
            (
                "bảng giá chưa thuế: so giá đã gồm thuế, thấp hơn thì thắng",
                vec![list(100, 0), group(with_tax(offer(92, 0), 99))],
                Some(92),
            ),
            (
                "bảng giá chưa thuế trông thấp hơn, gồm thuế thì bằng",
                vec![list(100, 0), group(with_tax(offer(93, 0), 100))],
                Some(100),
            ),
            (
                "hai giá cùng chưa thuế thì so thẳng",
                vec![untaxed(list(100, 0)), group(untaxed(offer(80, 0)))],
                Some(80),
            ),
            ("không có giá cho mọi người thì không bán", vec![group(offer(80, 0))], None),
            ("không có gì", vec![], None),
        ] {
            // Thứ tự đọc từ database không đổi kết quả.
            let mut reversed = offers.clone();
            reversed.reverse();
            for offers in [offers, reversed] {
                let decided = decide(&offers, When::At(at(10)));
                assert_eq!(decided.map(|one| one.offer.amount_minor), expected, "{why}");
            }
        }
    }

    #[test]
    fn gia_gach_la_gia_da_ap_dung() {
        let compare = |offers: &[Offer]| decide(offers, When::At(at(10))).unwrap().compare_at_minor;
        let before = |offer: Offer, minor: i64| Offer { before_minor: Some(minor), ..offer };
        assert_eq!(compare(&[list(100, 0), before(sale(70, 0, 0, 20), 100)]), Some(100));
        assert_eq!(compare(&[list(100, 0), sale(70, 0, 0, 20)]), None, "chưa chốt được giá trước");
        assert_eq!(compare(&[list(100, 0), before(sale(120, 0, 0, 20), 100)]), None, "không giảm");
        assert_eq!(compare(&[Offer { typed_minor: Some(500), ..list(100, 0) }]), None, "gõ tay");
        assert_eq!(
            compare(&[list(100, 0), group(offer(80, 0))]),
            Some(100),
            "giá người ngoài nhóm"
        );
        let untaxed = Offer { tax_included: false, with_tax_minor: Some(88), ..offer(80, 0) };
        assert_eq!(compare(&[list(100, 0), group(untaxed)]), None, "khác cách gồm thuế");
    }

    #[test]
    fn ngay_truoc_va_lan_doi_toi() {
        let offers = [list(100, 0), sale(70, 0, 5, 10), sale(60, 0, 10, 20)];
        let before =
            |minute| for_everyone(&offers, When::Before(at(minute)), false).unwrap().amount_minor;
        assert_eq!((before(5), before(10), before(20)), (100, 70, 60));
        assert_eq!(for_everyone(&offers, When::At(at(7)), true).unwrap().amount_minor, 100);
        assert_eq!(next_change(&offers, at(0)), Some(at(5)));
        assert_eq!(next_change(&offers, at(5)), Some(at(10)));
        assert_eq!(next_change(&offers, at(20)), None);
    }
}
