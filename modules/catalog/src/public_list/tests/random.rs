//! Bảng giá theo khoảng giờ so với hàm tính giá của website, trên một lịch giá sinh ngẫu nhiên: mọi website, mọi mốc giờ, phải bằng nhau.

use super::*;

/// Dãy số giả ngẫu nhiên cố định, để lần nào cũng chạy cùng một lịch.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: i64) -> i64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        i64::try_from(self.0 % u64::try_from(sides).unwrap()).unwrap()
    }
}

#[tokio::test]
async fn khop_gia_o_moi_website_moi_gio() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let mut dice = Dice(0x5eed_1234_5678_9abc);
        let mut goods = Vec::new();
        for number in 0..5 {
            let sizes = [("s", 100 + dice.roll(400)), ("m", 100 + dice.roll(400))];
            goods.push(on_sale(app, "ada", sized(&format!("Hàng {number}"), &sizes)).await);
        }
        let units = [world.tree.root, world.tree.a, world.tree.a1, world.tree.b];
        for hour in 8..12_i8 {
            world.go(at(hour, 0));
            for _ in 0..6 {
                let product = &goods[usize::try_from(dice.roll(5)).unwrap()];
                let variant = &product["variants"][usize::try_from(dice.roll(2)).unwrap()]["id"];
                let from = at(hour + i8::try_from(dice.roll(3)).unwrap(), 10);
                let mut body = json!({
                    "org_id": units[usize::try_from(dice.roll(4)).unwrap()].as_uuid(),
                    "items": [{"variant_id": variant, "amount_minor": 1 + dice.roll(700)}],
                });
                if dice.roll(4) > 0 {
                    body["starts_at"] = json!(from);
                }
                if dice.roll(2) > 0 {
                    body["ends_at"] = json!(from + autoxide_kernel::time::Duration::from_mins(50));
                }
                // Trùng giờ với giá đã hẹn thì bị từ chối (409): bỏ qua, lịch vẫn đủ rối.
                let (status, answer) =
                    crate::tests::send(app, "ada", "POST", "/price-changes", "*", Some(body)).await;
                assert!(status.is_success() || status.as_u16() == 409, "{answer}");
            }
            for minute in [0, 5, 10, 30, 59] {
                world.go(at(hour, minute));
                for site in ["", "&site=a", "&site=a1", "&site=b"] {
                    // Con số lấy từ hàm tính giá; thứ tự lấy từ bảng.
                    let mut expected: Vec<i64> =
                        walk(app, site).await.into_iter().map(|(_, price)| price).collect();
                    expected.sort_unstable();
                    let sorted = walk(app, &format!("&sort=price&limit=2{site}")).await;
                    let sorted: Vec<i64> = sorted.into_iter().map(|(_, price)| price).collect();
                    assert_eq!(sorted, expected, "{hour}:{minute} {site}");
                    let middle = expected[2];
                    let low = walk(app, &format!("&sort=price&price_max={middle}{site}")).await;
                    assert!(low.len() >= 3 && low.iter().all(|(_, price)| *price <= middle));
                }
            }
            if hour % 2 == 0 {
                world.work().await;
            }
        }
    })
    .await
    .unwrap();
}
