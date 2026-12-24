//! The file layer (ADR 0003, step K5).

pub mod cache;
pub mod cred;
pub mod inode;
pub mod page;
pub mod pageio;
pub mod types;
pub mod wait;

#[cfg(test)]
mod tests;
