//! Test của module, trên database `TEST_DATABASE_URL` chọn: không đặt là SQLite, URL `postgres://…` là PostgreSQL. Chạy trên cả hai: `./check.sh` làm việc đó.
//!
//! `TestApp` dựng module như server cùng `content`, `catalog`, `customers`, `inventory`, `orders` THẬT; chỉ danh mục hành chính, hộp thư, hộp thông báo và hãng vận chuyển
//! ([`carrier::FakeCarrier`]) là giả. Mọi thứ đi qua REST, MCP và trait thật. [`kit::audit`] đối chiếu mọi kiện với đơn, kho và tiền; gọi nó ở cuối mọi kịch bản.

mod buyers;
mod carrier;
mod cash;
mod fees;
mod files;
mod following;
mod hooks;
mod interrupted;
mod isolation;
pub(crate) mod kit;
mod labels;
mod messages;
mod moderation;
mod no_cash;
mod notices;
mod offers;
mod overview;
mod parcels;
mod people;
mod races;
mod random;
mod relocation;
mod review;
mod review10;
mod review11;
mod review12;
mod review13;
mod review14;
mod review15;
mod review16;
mod review17;
mod review18;
mod review19;
mod review2;
mod review20;
mod review21;
mod review22;
mod review23;
mod review24;
mod review25;
mod review26;
mod review27;
mod review3;
mod review4;
mod review5;
mod review6;
mod review7;
mod review8;
mod review9;
mod settings;
mod silent;
mod tables;
mod tools;
mod twins;

use kit::*;
