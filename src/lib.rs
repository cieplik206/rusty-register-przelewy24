#![recursion_limit = "256"]

//! Przelewy24 for Rusty Register: the `przelewy24` payment method, its payment pages and status
//! notifications, and refunds of the orders it paid.

pub mod checkout;
pub mod client;
pub mod config;
mod console;
mod gateway;
pub mod http;
pub mod method;
pub mod models;
pub mod money;
pub mod payments;
pub mod protocol;
pub mod refunds;
pub mod settlement;

mod provider;

pub use provider::Przelewy24ServiceProvider;

laravel::db::migrations!(pub fn migrations = "database/migrations");
