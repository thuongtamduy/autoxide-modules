//! Đồ nghề cho test quét bằng AI: nhà cung cấp giả ([`Robot`]), `files` giả ([`Drawer`]), và một app đã ghép sẵn ([`Stage`]).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;

use autoxide_files::api::{Attachments, FileInfo, Files, OpenedFile, PublicFile, RecordKey};
use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};

use super::*;
use crate::ai::notice::notice;
use crate::ai::provider::{Access, Failure, Provider, Question};
use crate::entity::{AiCheck, AiSettings};

/// Khoá giả: không được xuất hiện ở bất cứ đâu ngoài header gửi cho nhà cung cấp.
pub(crate) const KEY: &str = "sk-SECRET-MARKER-000000-x7Qa";

type Work = Box<dyn FnOnce() + Send>;

/// Bên trả lời giả. Không dặn gì thì báo `e-cigarettes` cho dòng nào có chữ `XẤU` và ảnh nào bắt đầu bằng byte 1.
#[derive(Default)]
pub(crate) struct Robot {
    /// Câu trả lời dặn sẵn, lấy lần lượt.
    pub script: Mutex<VecDeque<Result<String, Failure>>>,
    pub calls: Mutex<Vec<Call>>,
    /// Chạy một lần trong lúc đang trả lời.
    pub during: Mutex<Option<Work>>,
}

#[derive(Debug, Clone)]
pub(crate) struct Call {
    pub vendor: &'static str,
    pub model: String,
    pub key: String,
    pub rules: String,
    pub data: String,
    pub images: usize,
    pub pictures: Vec<Vec<u8>>,
}

impl Robot {
    pub(crate) fn say(&self, answer: Result<&str, Failure>) {
        self.script.lock().unwrap().push_back(answer.map(str::to_owned));
    }

    /// Các lượt gọi từ lần hỏi trước.
    pub(crate) fn take(&self) -> Vec<Call> {
        std::mem::take(&mut self.calls.lock().unwrap())
    }
}

#[autoxide_kernel::async_trait]
impl Provider for Robot {
    async fn ask(&self, access: &Access<'_>, question: &Question) -> Result<String, Failure> {
        self.calls.lock().unwrap().push(Call {
            vendor: access.vendor.code,
            model: access.model.to_owned(),
            key: String::from_utf8(access.key.to_vec()).unwrap(),
            rules: question.rules.clone(),
            data: question.data.clone(),
            images: question.images.len(),
            pictures: question.images.iter().map(|image| image.bytes.clone()).collect(),
        });
        let during = self.during.lock().unwrap().take();
        if let Some(during) = during {
            during();
        }
        if let Some(answer) = self.script.lock().unwrap().pop_front() {
            return answer;
        }
        let data: Value = serde_json::from_str(&question.data).unwrap();
        let lines = data["lines"].as_array().unwrap().iter();
        let bad = lines.filter(|line| line["text"].as_str().unwrap().contains("XẤU"));
        let mut ids: Vec<String> = bad.map(|line| text(line, "id").to_owned()).collect();
        let images = question.images.iter().filter(|image| image.bytes.first() == Some(&1));
        ids.extend(images.map(|image| image.id.clone()));
        let findings = ids.iter().map(|id| json!({"id": id, "group": "e-cigarettes"}));
        Ok(json!({"findings": findings.collect::<Vec<_>>()}).to_string())
    }
}

/// Lỗi của kho file giả; để riêng vì đây không phải mã lỗi của module này.
const AWAY: &str = "files.away";
const SEALED: &str = "files.location_not_removable";

/// `files` giả: mở được đúng các file đã đặt, dưới đúng khoá liên kết. Phần thứ hai: ID những file chưa ai công khai. Phần thứ ba: file mà
/// chủ nó thôi công khai đúng lúc nó được đọc. Phần thứ tư: từng lần hỏi "còn công khai không" sắp tới có hỏng không.
#[derive(Default)]
pub(crate) struct Drawer(
    pub Mutex<Vec<Sheet>>,
    pub Mutex<Vec<Uuid>>,
    pub Mutex<Option<Uuid>>,
    pub Mutex<Vec<bool>>,
);

/// Khoá liên kết, ID file, kiểu nội dung, nội dung.
type Sheet = (String, Uuid, &'static str, Vec<u8>);

#[autoxide_kernel::async_trait]
impl Attachments for Drawer {
    async fn attach(
        &self,
        _: &TenantContext,
        _: &Principal,
        _: &RecordKey,
        _: Uuid,
    ) -> Result<FileInfo, Error> {
        unreachable!()
    }

    async fn detach(
        &self,
        _: &TenantContext,
        _: &Principal,
        _: &RecordKey,
        _: Uuid,
    ) -> Result<(), Error> {
        unreachable!()
    }

    async fn list(
        &self,
        _: &TenantContext,
        _: &RecordKey,
        _: &PageRequest,
    ) -> Result<Page<FileInfo>, Error> {
        unreachable!()
    }

    async fn open(
        &self,
        _: &TenantContext,
        record: &RecordKey,
        file_id: Uuid,
    ) -> Result<OpenedFile, Error> {
        self.give(|(key, id, ..)| key == record.as_str() && *id == file_id)
    }

    async fn open_cleaned(
        &self,
        tenant: &TenantContext,
        record: &RecordKey,
        file_id: Uuid,
    ) -> Result<OpenedFile, Error> {
        let file = Attachments::open(self, tenant, record, file_id).await?;
        if file.info.content_type == "sealed" {
            return Err(Error::conflict(SEALED, "Its metadata cannot be removed."));
        }
        Ok(file)
    }
}

impl Drawer {
    fn give(&self, wanted: impl Fn(&Sheet) -> bool) -> Result<OpenedFile, Error> {
        let found = self.0.lock().unwrap().iter().find(|sheet| wanted(sheet)).cloned();
        let (_, id, kind, bytes) = found.ok_or_else(|| no_file(false))?;
        // Chủ ảnh thôi công khai đúng lúc ảnh đang được đọc.
        self.1.lock().unwrap().extend(self.2.lock().unwrap().take_if(|closing| *closing == id));
        if kind == "broken" {
            return Err(Error::internal("the storage is away"));
        }
        if kind == "pending" {
            return Err(no_file(true));
        }
        let size = u64::try_from(bytes.len()).unwrap();
        let info = FileInfo::new(id, "photo", kind, size, "", Timestamp::now());
        let content = futures_util::stream::iter([Ok(bytes.into())]);
        Ok(OpenedFile::new(info, Box::pin(content)))
    }
}

#[autoxide_kernel::async_trait]
impl Files for Drawer {
    async fn find(&self, _: &TenantContext, _: &Principal, _: Uuid) -> Result<FileInfo, Error> {
        unreachable!()
    }

    async fn open(&self, _: &TenantContext, _: &Principal, _: Uuid) -> Result<OpenedFile, Error> {
        unreachable!()
    }

    async fn open_cleaned(
        &self,
        _: &TenantContext,
        _: &Principal,
        _: Uuid,
    ) -> Result<OpenedFile, Error> {
        unreachable!("bộ quét mở ảnh theo bản ghi, không mượn quyền của ai")
    }

    async fn cleaned_size(&self, _: &TenantContext, _: &Principal, _: Uuid) -> Result<u64, Error> {
        unreachable!()
    }

    async fn public_files(
        &self,
        _: &TenantContext,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, PublicFile>, Error> {
        // Bản sao trễ: chưa biết ảnh nào vừa thôi công khai. Hỏi ở đây để quyết định gửi ảnh ra ngoài là sai.
        Ok(ids.iter().map(|id| (*id, PublicFile::new("/x"))).collect())
    }

    async fn public_now(&self, _: &TenantContext, ids: &[Uuid]) -> Result<HashSet<Uuid>, Error> {
        let mut fails = self.3.lock().unwrap();
        if !fails.is_empty() && fails.remove(0) {
            return Err(Error::unavailable(AWAY, "The file store is away."));
        }
        let private = self.1.lock().unwrap();
        Ok(ids.iter().copied().filter(|id| !private.contains(id)).collect())
    }
}

pub(crate) struct Stage {
    pub app: TestApp,
    pub shelf: Arc<Shelf>,
    pub robot: Arc<Robot>,
    pub drawer: Arc<Drawer>,
    pub tenant: TenantContext,
}

pub(crate) async fn stage(test: &TestDatabase) -> Stage {
    let (shelf, robot) = (Arc::new(Shelf::default()), Arc::new(Robot::default()));
    let drawer = Arc::new(Drawer::default());
    let app = TestApp::builder(test)
        .user("ada", 0xada, &ALL)
        .user("bob", 0xb0b, &["moderation.read", "moderation.manage", "shop.read"])
        .provide::<dyn Attachments>(drawer.clone())
        .provide::<dyn Files>(drawer.clone())
        .module(Shop(shelf.clone()))
        .module(crate::module_with(robot.clone()))
        .build()
        .await
        .unwrap();
    app.clock().set(Timestamp::now());
    let tenant = app.default_tenant();
    Stage { app, shelf, robot, drawer, tenant }
}

/// Cài đặt đầy đủ, chỉ quét chữ; `change` thay từng phần.
pub(crate) fn settings(change: Value) -> Value {
    let mut body = json!({
        "provider": "openai",
        "model": "any-model",
        "api_key": KEY,
        "texts": true,
        "pictures": false,
        "accept_notice": notice().unwrap().version,
    });
    for (key, value) in change.as_object().unwrap() {
        body[key] = value.clone();
    }
    body
}

impl Stage {
    pub(crate) async fn turn_on(&self, change: Value) -> Value {
        ok(&self.app, "ada", "PUT", "/ai", Some(settings(change))).await["data"].clone()
    }

    pub(crate) async fn status(&self) -> Value {
        ok(&self.app, "ada", "GET", "/ai", None).await["data"].clone()
    }

    /// Lưu hàng, rồi chờ qua thời gian gộp cho AI xem.
    pub(crate) async fn save(&self, id: Uuid, name: &str) {
        self.shelf.set(&self.tenant, id, root(&self.app), name, "");
        saved(&self.tenant, id).await;
        self.wait(Duration::from_secs(31)).await;
    }

    pub(crate) async fn wait(&self, time: Duration) {
        settle(&self.app).await;
        self.app.clock().advance(time);
        settle(&self.app).await;
    }

    pub(crate) async fn row(&self) -> AiSettings {
        self.tenant.db().read_latest().find::<AiSettings>().one().await.unwrap().unwrap()
    }

    pub(crate) async fn checks(&self) -> Vec<AiCheck> {
        self.tenant.db().read_latest().find::<AiCheck>().all().await.unwrap()
    }
}
