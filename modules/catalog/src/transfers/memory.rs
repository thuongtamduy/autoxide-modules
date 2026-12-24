//! Điều một lượt nhập đã thấy, giữa các dòng của nó: khung nhập của core gọi từng dòng rời nhau. Chỉ ở trong bộ nhớ:
//! mất (khởi động lại giữa lượt) thì chỉ có thể báo lỗi thừa, không bao giờ ghi thêm hay ghi đè.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, PoisonError};

use uuid::Uuid;

/// Số lượt nhớ cùng lúc.
const REMEMBERED: usize = 8;

#[derive(Default)]
pub(super) struct Memory(Mutex<VecDeque<(Uuid, HashMap<String, String>)>>);

impl Memory {
    pub(super) fn get(&self, import: Uuid, key: &str) -> Option<String> {
        let imports = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        imports.iter().find(|(id, _)| *id == import)?.1.get(key).cloned()
    }

    pub(super) fn put(&self, import: Uuid, key: String, value: String) {
        let mut imports = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, seen)) = imports.iter_mut().find(|(id, _)| *id == import) {
            seen.insert(key, value);
            return;
        }
        if imports.len() >= REMEMBERED {
            imports.pop_front();
        }
        imports.push_back((import, HashMap::from([(key, value)])));
    }
}
