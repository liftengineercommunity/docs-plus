//! docs+ の本体。CLI（`docs+`）・MCP サーバー・デスクトップアプリから同じものを呼ぶ。

pub mod analytics;
pub mod app;
pub mod audit;
pub mod config;
pub mod conflict;
pub mod docs;
pub mod error;
pub mod frontmatter;
pub(crate) mod fsutil;
pub mod git;
pub mod index;
pub mod init;
pub mod lazy_fetch;
pub mod mcp;
pub mod paths;
pub mod rules;
pub mod search;
pub mod star;
pub mod state;
pub mod sync;
pub mod text;
pub mod write;
