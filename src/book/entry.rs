// SPDX-License-Identifier: BSD-3-Clause
#[path = "mod.rs"]
mod book;
pub use book::dispatch as execute;
