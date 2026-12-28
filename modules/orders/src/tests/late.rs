//! Hai lệnh cùng đổi hạn giữ hàng, tới kho không đúng thứ tự. Kho ở đây là kho thật, bọc thêm chỗ dừng và chỗ hỏng ở lệnh gia hạn, nên mỗi thứ tự chạy lại được y hệt.

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

use autoxide_kernel::module::{DormantContext, Manifest, Module, StartContext};
use inventory::api::{
    Availability, Held, Hold, HoldRequest, Quantity, ReturnRequest, StockQuery, UnitCost,
};
use tokio::sync::oneshot::{Receiver, Sender, channel};

use super::*;
use crate::service::OrderService;

/// Lệnh gia hạn thứ n làm gì; hết kịch bản thì chạy như thường.
enum Act {
    /// Dừng TRƯỚC khi tới kho: báo đã tới, đợi cho đi.
    Before(Sender<()>, Receiver<()>),
    /// Kho làm xong rồi mới dừng, trước khi bên gọi biết.
    After(Sender<()>, Receiver<()>),
    Fail,
}

/// Một chỗ dừng, và hai đầu để test điều khiển: đợi lệnh tới đó, rồi cho đi.
fn stop(at: fn(Sender<()>, Receiver<()>) -> Act) -> (Act, Receiver<()>, Sender<()>) {
    let (here, arrived) = channel();
    let (go, wait) = channel();
    (at(here, wait), arrived, go)
}

struct Gate {
    inner: Arc<dyn Inventory>,
    plan: Arc<Plan>,
}

#[derive(Default)]
struct Plan(Mutex<VecDeque<Act>>, OnceLock<Arc<OrderService>>);

impl Plan {
    fn set(&self, acts: impl IntoIterator<Item = Act>) {
        *self.0.lock().unwrap() = acts.into_iter().collect();
    }

    fn is_done(&self) -> bool {
        self.0.lock().unwrap().is_empty()
    }
}

#[autoxide_kernel::async_trait]
impl Inventory for Gate {
    async fn keep(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        key: HoldKey<'_>,
        until: Option<Timestamp>,
    ) -> Result<Hold, Error> {
        // Bỏ khoá `Mutex` trước mọi `.await`: giữ nó qua `.await` thì lệnh kia không đọc được kịch bản.
        let act = self.plan.0.lock().unwrap().pop_front();
        match act {
            Some(Act::Before(here, go)) => {
                here.send(()).unwrap();
                go.await.unwrap();
                self.inner.keep(tenant, actor, key, until).await
            }
            Some(Act::After(here, go)) => {
                let answer = self.inner.keep(tenant, actor, key, until).await;
                here.send(()).unwrap();
                go.await.unwrap();
                answer
            }
            Some(Act::Fail) => Err(Error::internal("the warehouse does not answer")),
            None => self.inner.keep(tenant, actor, key, until).await,
        }
    }

    async fn availability(
        &self,
        tenant: &TenantContext,
        query: StockQuery<'_>,
    ) -> Result<Vec<Availability>, Error> {
        self.inner.availability(tenant, query).await
    }

    async fn hold(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        request: HoldRequest<'_>,
    ) -> Result<Held, Error> {
        self.inner.hold(tenant, actor, request).await
    }

    async fn release(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        key: HoldKey<'_>,
    ) -> Result<Hold, Error> {
        self.inner.release(tenant, actor, key).await
    }

    async fn commit(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        key: HoldKey<'_>,
    ) -> Result<Hold, Error> {
        self.inner.commit(tenant, actor, key).await
    }

    async fn take_back(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        request: ReturnRequest<'_>,
    ) -> Result<Hold, Error> {
        self.inner.take_back(tenant, actor, request).await
    }

    async fn commit_part(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        key: HoldKey<'_>,
        part_key: &str,
        lines: &[Quantity],
    ) -> Result<Hold, Error> {
        self.inner.commit_part(tenant, actor, key, part_key, lines).await
    }

    async fn change(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        request: HoldRequest<'_>,
    ) -> Result<Held, Error> {
        self.inner.change(tenant, actor, request).await
    }

    async fn unit_costs(
        &self,
        tenant: &TenantContext,
        query: StockQuery<'_>,
    ) -> Result<Vec<UnitCost>, Error> {
        self.inner.unit_costs(tenant, query).await
    }

    async fn find_hold(
        &self,
        tenant: &TenantContext,
        key: HoldKey<'_>,
    ) -> Result<Option<Hold>, Error> {
        self.inner.find_hold(tenant, key).await
    }
}

/// Module `orders` thật, chỉ khác là đứng trên [`Gate`].
struct Gated(crate::OrdersModule, Arc<Plan>);

impl Module for Gated {
    fn manifest(&self) -> Manifest {
        self.0.manifest()
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let inner = context.require::<dyn Inventory>()?;
        let gate = Arc::new(Gate { inner, plan: self.1.clone() });
        let service = crate::start_with(context, gate)?;
        assert!(self.1.1.set(service).is_ok(), "module chỉ được dựng một lần");
        Ok(())
    }

    fn dormant(&self, context: &mut DormantContext<'_>) -> Result<(), Error> {
        self.0.dormant(context)
    }
}

/// Cửa hàng trên kho có chỗ dừng, và một đơn chuyển khoản 138.000 đang chờ tiền.
async fn waiting(test: &TestDatabase) -> (Arc<Store>, Arc<Plan>, Value) {
    let plan = Arc::new(Plan::default());
    let gated = Gated(crate::OrdersModule, plan.clone());
    let app = people(depended(TestApp::builder(test)).module(gated)).build().await.unwrap();
    let store = stock_up(app).await;
    let pan = store.goods("CHAO", 108_000, 9).await;
    let order = store.buys("lan", &[(&pan, 1)], json!({"payment_method": "bank_transfer"})).await;
    (Arc::new(store), plan, order)
}

type Answer = tokio::task::JoinHandle<(StatusCode, Value)>;

/// Gửi lệnh ở luồng khác, theo đồng hồ của cửa hàng.
fn send(store: &Arc<Store>, order: &Value, what: &str, body: Value) -> Answer {
    let (store, clock) = (store.clone(), store.clock().clone());
    let uri = format!("/orders/{}/{what}", id(order));
    tokio::spawn(async move { clock.run(call(&store, "boss", "POST", &uri, Some(body))).await })
}

fn extend(store: &Arc<Store>, order: &Value) -> Answer {
    send(store, order, "extend", json!({"until": "2026-12-24T03:00:00Z"}))
}

fn pay(store: &Arc<Store>, order: &Value) -> Answer {
    let body =
        json!({"key": "1", "method": "bank_transfer", "amount_minor": 138_000, "reference": "GD1"});
    send(store, order, "payments", body)
}

async fn done(answer: Answer) {
    let (status, answer) = answer.await.unwrap();
    assert_eq!(status.as_u16(), 200, "{answer}");
}

/// Đơn đã trả đủ thì kho giữ như đơn không có hạn: 30 ngày, và job gia hạn dần.
async fn held_for_long(store: &Store, order: &Value) {
    let tenant = store.default_tenant();
    let read = tenant.db().read_latest();
    let find = read.find::<Order>().filter(Order::ID.eq(uuid(&id(order))));
    let row = find.one().await.unwrap().unwrap();
    assert_eq!((row.stock.as_str(), row.expires_at), (stock::HELD, None));
    let key = format!("{}:{}", row.id, row.hold_attempt);
    let inventory = store.api::<dyn Inventory>().unwrap();
    let hold = inventory.find_hold(&tenant, HoldKey::new("orders", &key)).await.unwrap().unwrap();
    assert_eq!(hold.status, HoldStatus::Held);
    assert!(hold.until.unwrap() > at("2027-01-10T00:00:00Z"), "{:?}", hold.until);
    audit(store).await;
}

/// Lệnh trả tiền đã gọi kho xong mà chưa kịp ghi `held`; đúng lúc đó lệnh gia hạn cũ tới kho, ghi đè hạn, rồi đọc đơn (còn `to_keep`). Nó phải làm cho lần ghi `held` kia không ăn, vì
/// `held` rồi thì không ai gọi kho lại nữa. Khe này nằm giữa hai lần đọc đơn của lệnh gia hạn, nên phần của lệnh đó ở đây gọi thẳng từng bước.
#[tokio::test]
async fn gia_han_toi_kho_khi_lenh_tra_tien_chua_ghi_xong() {
    TestDatabase::run(async |test| {
        let (store, plan, order) = waiting(test).await;
        let (stopped, here, go) = stop(Act::After);
        plan.set([stopped]);
        let paying = pay(&store, &order);
        here.await.unwrap();

        let (tenant, id) = (store.default_tenant(), uuid(&id(&order)));
        let old = at("2026-12-24T03:00:00Z");
        let inventory = store.api::<dyn Inventory>().unwrap();
        let key = format!("{id}:1");
        let key = HoldKey::new("orders", &key);
        let until = Some(old + Duration::from_hours(1));
        inventory.keep(&tenant, Actor::system(), key, until).await.unwrap();
        let service = plan.1.get().unwrap();
        service.keep_as_now(&tenant, id, 1, Some(old)).await.unwrap();

        go.send(()).unwrap();
        done(paying).await;
        held_for_long(&store, &order).await;
    })
    .await
    .unwrap();
}

/// Đơn trả tiền xong hẳn rồi lệnh gia hạn cũ mới tới kho, và lúc sửa lại thì kho lỗi tạm: việc sửa phải còn đó cho job làm nốt.
#[tokio::test]
async fn sua_han_giu_ma_kho_loi_thi_job_lam_not() {
    TestDatabase::run(async |test| {
        let (store, plan, order) = waiting(test).await;
        let (old, here, go) = stop(Act::Before);
        plan.set([old]);
        let old = extend(&store, &order);
        here.await.unwrap();
        done(pay(&store, &order)).await;
        plan.set([Act::Fail]);
        go.send(()).unwrap();
        done(old).await;
        assert!(plan.is_done(), "lệnh gia hạn cũ không gọi kho lại");
        pass(&store, Duration::from_mins(40)).await;
        held_for_long(&store, &order).await;
    })
    .await
    .unwrap();
}
